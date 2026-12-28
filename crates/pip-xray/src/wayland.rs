// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Native Wayland `zwlr_layer_shell_v1` + `wp_viewporter` GPU-scaled overlay renderer.
//!
//! Uses `wp_viewport.set_destination(slot.width, slot.height)` so the Wayland compositor GPU
//! scales native cropped PipeWire pixels directly in hardware with zero CPU resampling.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pip_xray_core::composite::{composite_video_frame, FrameStyle};
use pip_xray_core::{
    draw_hud_bar, format_hud_line, Config, CursorEvent, CursorTracker, CursorZone, ProjectionSlot,
    RevealMode, RevealStateMachine, SlotAnchor,
};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    registry_handlers,
};
use tracing::{info, warn};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection as WlConnection, Dispatch, QueueHandle};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

use crate::capture::{CapturePipeline, CapturedFrame, FrameMailbox};
use crate::ipc::{ControlCommand, DaemonStatus};

fn anchor_to_wlr(anchor: SlotAnchor) -> Anchor {
    match anchor {
        SlotAnchor::TopLeft => Anchor::TOP | Anchor::LEFT,
        SlotAnchor::TopRight => Anchor::TOP | Anchor::RIGHT,
        SlotAnchor::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
        SlotAnchor::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
        SlotAnchor::Center => Anchor::empty(),
    }
}

const HUD_LOGICAL_HEIGHT: u32 = 26;
const HUD_LOGICAL_GAP: u32 = 6;

struct OverlayApp {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    viewporter: Option<wp_viewporter::WpViewporter>,
    shm: Shm,
    pool: SlotPool,

    layer: Option<LayerSurface>,
    viewport: Option<wp_viewport::WpViewport>,
    configured: bool,
    slot_width: u32,
    slot_height: u32,
    hud_enabled: bool,
    exit: bool,
}

impl Dispatch<wp_viewporter::WpViewporter, ()> for OverlayApp {
    fn event(
        _: &mut Self,
        _: &wp_viewporter::WpViewporter,
        _: wp_viewporter::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_viewport::WpViewport, ()> for OverlayApp {
    fn event(
        _: &mut Self,
        _: &wp_viewport::WpViewport,
        _: wp_viewport::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl OverlayApp {
    fn total_logical_height(&self) -> u32 {
        if self.hud_enabled {
            self.slot_height + HUD_LOGICAL_HEIGHT + HUD_LOGICAL_GAP
        } else {
            self.slot_height
        }
    }

    fn create_surface_for_slot(&mut self, qh: &QueueHandle<Self>, slot: &ProjectionSlot) {
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.layer = None;
        self.configured = false;
        self.slot_width = slot.width;
        self.slot_height = slot.height;
        let total_h = self.total_logical_height();

        let target_output: Option<wl_output::WlOutput> = self.output_state.outputs().find(|o| {
            self.output_state
                .info(o)
                .and_then(|i| i.name)
                .is_some_and(|n| n.eq_ignore_ascii_case(&slot.output))
        });

        if target_output.is_none() {
            warn!(
                requested = %slot.output,
                "Target wl_output not found yet; binding to compositor default output"
            );
        } else {
            info!(
                slot = %slot.name,
                output = %slot.output,
                width = slot.width,
                height = total_h,
                debug_hud = self.hud_enabled,
                gpu_viewport = self.viewporter.is_some(),
                "Binding Magic Window layer surface to output"
            );
        }

        let wl_surface = self.compositor_state.create_surface(qh);
        // Empty input region -> 100% click-through & zero focus stealing
        if let Ok(empty_region) = Region::new(&self.compositor_state) {
            wl_surface.set_input_region(Some(empty_region.wl_region()));
        }

        if let Some(vp_global) = &self.viewporter {
            let vp = vp_global.get_viewport(&wl_surface, qh, ());
            vp.set_destination(slot.width as i32, total_h as i32);
            self.viewport = Some(vp);
        }

        let layer = self.layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Overlay,
            Some("pip-xray"),
            target_output.as_ref(),
        );
        layer.set_anchor(anchor_to_wlr(slot.anchor));
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_exclusive_zone(-1);
        layer.set_size(slot.width, total_h);

        let (top, right, bottom, left) = match slot.anchor {
            SlotAnchor::TopLeft => (slot.margin_y, 0, 0, slot.margin_x),
            SlotAnchor::TopRight => (slot.margin_y, slot.margin_x, 0, 0),
            SlotAnchor::BottomLeft => (0, 0, slot.margin_y, slot.margin_x),
            SlotAnchor::BottomRight => (0, slot.margin_x, slot.margin_y, 0),
            SlotAnchor::Center => (0, 0, 0, 0),
        };
        layer.set_margin(top, right, bottom, left);
        layer.commit();

        self.layer = Some(layer);
    }

    /// Blits an optional telemetry HUD strip directly above the cropped video buffer and lets
    /// `wp_viewporter` scale the whole surface cleanly on the GPU.
    /// Returns compositing duration in microseconds.
    fn draw_frame(
        &mut self,
        buf_w: u32,
        buf_h: u32,
        src_bgra: &[u8],
        style: FrameStyle,
        hud_text: Option<&str>,
    ) -> u64 {
        let Some(layer) = &self.layer else {
            return 0;
        };
        if !self.configured || self.slot_width == 0 || self.slot_height == 0 {
            return 0;
        }
        let start = Instant::now();
        let (vid_w, vid_h) = if self.viewport.is_some() && buf_w > 0 && buf_h > 0 {
            (buf_w, buf_h)
        } else {
            (self.slot_width, self.slot_height)
        };

        // Scale HUD pixel rows proportionally to video buffer height so HUD stays crisp & exact height
        let (hud_h, gap_h) = if self.hud_enabled {
            let ratio = f64::from(vid_h) / f64::from(self.slot_height.max(1));
            (
                (f64::from(HUD_LOGICAL_HEIGHT) * ratio).round().max(18.0) as u32,
                (f64::from(HUD_LOGICAL_GAP) * ratio).round().max(4.0) as u32,
            )
        } else {
            (0, 0)
        };
        let total_buf_h = vid_h + hud_h + gap_h;
        let stride = (vid_w as i32) * 4;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            vid_w as i32,
            total_buf_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return 0;
        };

        let hud_bytes = ((hud_h + gap_h) as usize) * (vid_w as usize) * 4;
        if self.hud_enabled {
            if let Some(txt) = hud_text {
                draw_hud_bar(
                    &mut canvas[..hud_bytes],
                    vid_w,
                    hud_h,
                    gap_h,
                    txt,
                    style.opacity,
                    style.revealed || style.mode == RevealMode::Pin,
                );
            } else {
                canvas[..hud_bytes].fill(0);
            }
        }

        composite_video_frame(src_bgra, &mut canvas[hud_bytes..], vid_w, vid_h, style);

        if let Some(vp) = &self.viewport {
            vp.set_destination(self.slot_width as i32, self.total_logical_height() as i32);
        }

        let surf = layer.wl_surface();
        buffer
            .attach_to(surf)
            .expect("failed to attach Wayland SHM buffer");
        surf.damage_buffer(0, 0, vid_w as i32, total_buf_h as i32);
        surf.commit();
        start.elapsed().as_micros() as u64
    }
}

impl CompositorHandler for OverlayApp {
    fn scale_factor_changed(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for OverlayApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for OverlayApp {
    fn closed(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.slot_width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            let hud_extra = if self.hud_enabled {
                HUD_LOGICAL_HEIGHT + HUD_LOGICAL_GAP
            } else {
                0
            };
            self.slot_height = configure.new_size.1.saturating_sub(hud_extra).max(64);
        }
        self.configured = true;
    }
}

impl ShmHandler for OverlayApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(OverlayApp);
delegate_output!(OverlayApp);
delegate_shm!(OverlayApp);
delegate_layer!(OverlayApp);
delegate_registry!(OverlayApp);

impl ProvidesRegistryState for OverlayApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

/// Runs the event-driven native Wayland Layer-Shell + `wp_viewporter` loop.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn run_overlay_loop(
    mut cfg: Config,
    capture: &CapturePipeline,
    mailbox: &Arc<FrameMailbox>,
    tracker: &mut dyn CursorTracker,
    cmd_rx: &mpsc::Receiver<ControlCommand>,
    status_out: &Arc<Mutex<DaemonStatus>>,
    shutdown_flag: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    let conn = WlConnection::connect_to_env()
        .map_err(|e| format!("failed to connect to Wayland compositor: {e}"))?;
    let (globals, mut event_queue) =
        registry_queue_init(&conn).map_err(|e| format!("Wayland registry init failed: {e}"))?;
    let qh = event_queue.handle();

    let compositor_state = CompositorState::bind(&globals, &qh)
        .map_err(|e| format!("wl_compositor unavailable: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|e| format!("zwlr_layer_shell_v1 unavailable on this compositor: {e}"))?;
    let viewporter: Option<wp_viewporter::WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm unavailable: {e}"))?;
    let output_state = OutputState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);

    let initial_slot = cfg.active_slot().map_err(|e| e.to_string())?.clone();
    // Pre-size pool for native cropped ultrawide double buffering (~16 MB)
    let pool = SlotPool::new(16 * 1024 * 1024, &shm)
        .map_err(|e| format!("failed to allocate Wayland SHM pool: {e}"))?;

    let mut app = OverlayApp {
        registry_state,
        output_state,
        compositor_state,
        layer_shell,
        viewporter,
        shm,
        pool,
        layer: None,
        viewport: None,
        configured: false,
        slot_width: initial_slot.width,
        slot_height: initial_slot.height,
        hud_enabled: cfg.behavior.debug_hud,
        exit: false,
    };

    event_queue
        .roundtrip(&mut app)
        .map_err(|e| format!("Wayland roundtrip 1 failed: {e}"))?;
    event_queue
        .roundtrip(&mut app)
        .map_err(|e| format!("Wayland roundtrip 2 failed: {e}"))?;

    app.create_surface_for_slot(&qh, &initial_slot);
    event_queue
        .roundtrip(&mut app)
        .map_err(|e| format!("Wayland layer configure roundtrip failed: {e}"))?;

    let epoch = Instant::now();
    let mut sm = RevealStateMachine::new(&cfg.behavior, 0);
    let mut render_frame = CapturedFrame::default();
    let mut last_gen: u64 = 0;
    let mut last_event_seq: u64 = 0;
    let mut last_drawn_opacity: f32 = -1.0;
    let mut last_hud_text = String::new();
    let mut last_hud_check_ms: u64 = 0;
    let mut force_redraw = true;

    while !app.exit && !shutdown_flag.load(std::sync::atomic::Ordering::Relaxed) {
        let now_ms = epoch.elapsed().as_millis() as u64;

        // 1. Drain cursor events from tracker
        while let Some(ev) = tracker.try_recv() {
            match ev {
                CursorEvent::EnteredZone => sm.on_cursor_entered(now_ms),
                CursorEvent::ExitedZone => sm.on_cursor_exited(now_ms),
            }
            force_redraw = true;
        }

        // 2. Drain D-Bus control commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                ControlCommand::SetMode(target) => {
                    if target.eq_ignore_ascii_case("cycle") {
                        let next = sm.cycle_mode(now_ms);
                        info!(mode = %next, "Cycled reveal mode");
                    } else if let Ok(m) = target.parse::<RevealMode>() {
                        sm.set_mode(m, now_ms);
                        info!(mode = %m, "Switched reveal mode");
                    } else {
                        warn!(target = %target, "Ignoring unknown reveal mode");
                    }
                    force_redraw = true;
                }
                ControlCommand::TogglePin => {
                    let next = sm.toggle_pin(now_ms);
                    info!(mode = %next, "Toggled pin mode");
                    force_redraw = true;
                }
                ControlCommand::SetSlot(target) => {
                    let res = if target.eq_ignore_ascii_case("next") {
                        cfg.cycle_slot(true).cloned()
                    } else if target.eq_ignore_ascii_case("prev") {
                        cfg.cycle_slot(false).cloned()
                    } else {
                        cfg.select_slot(&target).cloned()
                    };
                    match res {
                        Ok(slot) => {
                            app.create_surface_for_slot(&qh, &slot);
                            if let Err(e) = event_queue.roundtrip(&mut app) {
                                warn!("Wayland roundtrip failed after slot switch: {e}");
                            }
                            force_redraw = true;
                        }
                        Err(e) => warn!("Slot switch rejected: {e}"),
                    }
                }
                ControlCommand::SetAnchor(target) => match cfg.set_active_anchor(&target).cloned() {
                    Ok(slot) => {
                        app.create_surface_for_slot(&qh, &slot);
                        if let Err(e) = event_queue.roundtrip(&mut app) {
                            warn!("Wayland roundtrip failed after anchor switch: {e}");
                        }
                        info!(anchor = %slot.anchor, slot = %slot.name, "Snapped active slot anchor");
                        force_redraw = true;
                    }
                    Err(e) => warn!("Anchor switch rejected: {e}"),
                },
                ControlCommand::SetProfile(target) => {
                    let res = if target.eq_ignore_ascii_case("next") {
                        cfg.cycle_profile().map(|(n, p)| (n.to_string(), p.clone()))
                    } else {
                        cfg.select_profile(&target)
                            .map(|p| (target.clone(), p.clone()))
                    };
                    match res {
                        Ok((name, profile)) => {
                            capture.update_crop(profile.rect);
                            let zone = CursorZone {
                                rect: profile.rect.to_logical_rect(&cfg.source.as_logical_output()),
                                hysteresis_px: cfg.behavior.hysteresis_px,
                            };
                            if let Err(e) = tracker.update_zone(zone) {
                                warn!("Failed to update cursor tracker zone: {e}");
                            }
                            info!(profile = %name, "Switched occlusion profile");
                            force_redraw = true;
                        }
                        Err(e) => warn!("Profile switch rejected: {e}"),
                    }
                }
                ControlCommand::SetHud(target) => {
                    let next = match target.trim().to_ascii_lowercase().as_str() {
                        "on" | "true" | "1" | "enable" => true,
                        "off" | "false" | "0" | "disable" => false,
                        _ => !app.hud_enabled,
                    };
                    if next != app.hud_enabled {
                        app.hud_enabled = next;
                        cfg.behavior.debug_hud = next;
                        if let Ok(slot) = cfg.active_slot().cloned() {
                            app.create_surface_for_slot(&qh, &slot);
                            if let Err(e) = event_queue.roundtrip(&mut app) {
                                warn!("Wayland roundtrip failed after HUD toggle: {e}");
                            }
                        }
                        info!(debug_hud = next, "Toggled debug telemetry HUD");
                        force_redraw = true;
                    }
                }
                ControlCommand::Quit => {
                    info!("Received D-Bus Quit command");
                    app.exit = true;
                }
            }
        }

        // 3. Tick state machine, toggle zero-copy idle drop & Ghost Peek idle rate limit
        let snap = sm.tick(now_ms);
        mailbox.set_capture_active(snap.should_commit);
        let idle_throttle_us = if snap.mode == RevealMode::Peek
            && !snap.revealed
            && !snap.animating
            && cfg.behavior.idle_peek_fps > 0
        {
            1_000_000 / u64::from(cfg.behavior.idle_peek_fps)
        } else {
            0
        };
        mailbox.set_frame_interval_us(idle_throttle_us);

        let perf = mailbox.perf_snapshot();
        if let Ok(mut st) = status_out.lock() {
            st.mode = snap.mode.to_string();
            st.active_slot.clone_from(&cfg.active_slot);
            if let Ok(s) = cfg.active_slot() {
                st.active_anchor = s.anchor.as_str().to_string();
                st.target_output.clone_from(&s.output);
            }
            st.active_profile.clone_from(&cfg.source.active_profile);
            st.source_output.clone_from(&cfg.source.output);
            st.cursor_in_zone = snap.cursor_in_zone;
            st.opacity = snap.opacity;
            st.debug_hud = app.hud_enabled;
            st.perf = perf;
        }

        // 4. Render frame directly from mailbox (zero intermediate Vec clone)
        let cur_gen = mailbox.generation();
        let opacity_changed = (snap.opacity - last_drawn_opacity).abs() > 0.002;
        let need_clear_hidden = !snap.should_commit && last_drawn_opacity > 0.002;
        let target_out = cfg
            .active_slot()
            .map_or("?", |s| s.output.as_str())
            .to_string();

        // Refresh HUD once when idle FPS decays to 0.0 (commits 0 frames/sec once steady)
        let mut hud_decay_refresh = false;
        let mut precomputed_hud: Option<String> = None;
        if app.hud_enabled
            && snap.should_commit
            && now_ms.saturating_sub(last_hud_check_ms) >= 500
        {
            last_hud_check_ms = now_ms;
            let line = format_hud_line(snap.mode.as_str(), snap.cursor_in_zone, &target_out, &perf);
            if line != last_hud_text {
                hud_decay_refresh = true;
            }
            precomputed_hud = Some(line);
        }

        if need_clear_hidden {
            app.draw_frame(
                16,
                16,
                &[],
                FrameStyle {
                    opacity: 0.0,
                    mode: snap.mode,
                    revealed: false,
                    border_glow: false,
                    corner_radius: 0,
                },
                None,
            );
            last_drawn_opacity = 0.0;
            last_hud_text.clear();
            force_redraw = false;
        } else if snap.should_commit
            && (force_redraw || opacity_changed || cur_gen != last_gen || hud_decay_refresh)
        {
            let style = FrameStyle {
                opacity: snap.opacity,
                mode: snap.mode,
                revealed: snap.revealed,
                border_glow: cfg.behavior.border_glow,
                corner_radius: 18,
            };
            let hud_line = if app.hud_enabled {
                let line = precomputed_hud.unwrap_or_else(|| {
                    format_hud_line(snap.mode.as_str(), snap.cursor_in_zone, &target_out, &perf)
                });
                last_hud_text.clone_from(&line);
                Some(line)
            } else {
                None
            };
            let is_new_video = cur_gen != last_gen;
            if is_new_video {
                mailbox.take_latest(&mut render_frame);
            }
            let comp_us = app.draw_frame(
                render_frame.width,
                render_frame.height,
                &render_frame.bgra,
                style,
                hud_line.as_deref(),
            );
            let arrived_us = (render_frame.arrived_us > 0).then_some(render_frame.arrived_us);
            if comp_us > 0 && (is_new_video || opacity_changed) {
                mailbox.record_render(comp_us, if is_new_video { arrived_us } else { None });
            }
            last_gen = cur_gen;
            last_drawn_opacity = snap.opacity;
            force_redraw = false;
        }

        // 5. Flush & dispatch Wayland events (release buffers immediately)
        let _ = conn.flush();
        if let Some(guard) = event_queue.prepare_read() {
            let _ = guard.read();
        }
        if let Err(e) = event_queue.dispatch_pending(&mut app) {
            warn!("Wayland dispatch error: {e}");
            break;
        }

        // 6. Event-driven wait: wakes immediately (<0.1ms) on PipeWire frame, cursor, or D-Bus!
        let wait_dur = if snap.animating {
            Duration::from_millis(8)
        } else if snap.revealed && !snap.cursor_in_zone {
            // Grace timer counting down
            Duration::from_millis(20)
        } else {
            Duration::from_millis(80)
        };
        mailbox.wait_for_update(&mut last_event_seq, wait_dur);
    }

    Ok(())
}
