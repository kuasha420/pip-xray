// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Interactive full-screen Wayland Layer-Shell calibrator bound to the PIP source monitor.
//!
//! Supports both mouse click-and-drag across the hardware PIP bezel and keyboard fine-tuning:
//! - Mouse drag: draw rectangle directly over the occluded PIP region
//! - Arrow keys: nudge position (`Shift` = larger step)
//! - `W`/`A`/`S`/`D`: resize height/width (`Shift` = larger step)
//! - `1`/`2`/`3`/`4`: snap to Bottom-Right, Top-Right, Bottom-Left, Top-Left presets
//! - `Enter`: save calibrated profile to `config.toml`
//! - `Esc` / `Q`: cancel without saving

use std::time::Duration;

use pip_xray_core::composite::render_calibrator_overlay;
use pip_xray_core::{Config, NormalizedRect};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers,
};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm, registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection as WlConnection, QueueHandle};

struct CalibratorApp {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor_state: CompositorState,
    seat_state: SeatState,
    shm: Shm,
    pool: SlotPool,

    layer: Option<LayerSurface>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,

    configured: bool,
    width: u32,
    height: u32,
    rect: NormalizedRect,
    modifiers: Modifiers,
    drag_start: Option<(f64, f64)>,
    dirty: bool,
    saved: bool,
    exit: bool,
}

impl CalibratorApp {
    fn draw(&mut self) {
        let Some(layer) = &self.layer else {
            return;
        };
        if !self.configured || self.width == 0 || self.height == 0 {
            return;
        }
        let w = self.width;
        let h = self.height;
        let stride = (w as i32) * 4;
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(w as i32, h as i32, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };
        render_calibrator_overlay(canvas, w, h, self.rect);
        let surf = layer.wl_surface();
        buffer
            .attach_to(surf)
            .expect("failed to attach calibrator buffer");
        surf.damage_buffer(0, 0, w as i32, h as i32);
        surf.commit();
        self.dirty = false;
    }

    fn print_rect(&self) {
        let px = self.rect.to_pixel_rect(self.width.max(1), self.height.max(1));
        eprintln!(
            "[calibrate] norm=({:.4}, {:.4}, {:.4}, {:.4})  logical=({}, {}, {}x{})",
            self.rect.x, self.rect.y, self.rect.width, self.rect.height, px.x, px.y, px.width, px.height
        );
    }
}

impl CompositorHandler for CalibratorApp {
    fn scale_factor_changed(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for CalibratorApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for CalibratorApp {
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
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.dirty = true;
    }
}

impl ShmHandler for CalibratorApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for CalibratorApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &WlConnection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kb) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kb);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(pt) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(pt);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(pt) = self.pointer.take() {
                pt.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &WlConnection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for CalibratorApp {
    fn enter(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let step = if self.modifiers.shift { 0.02 } else { 0.004 };
        match event.keysym {
            Keysym::Return | Keysym::KP_Enter => {
                self.saved = true;
                self.exit = true;
            }
            Keysym::Escape | Keysym::q | Keysym::Q => {
                self.saved = false;
                self.exit = true;
            }
            Keysym::Left => {
                self.rect = self.rect.nudge(-step, 0.0);
                self.dirty = true;
            }
            Keysym::Right => {
                self.rect = self.rect.nudge(step, 0.0);
                self.dirty = true;
            }
            Keysym::Up => {
                self.rect = self.rect.nudge(0.0, -step);
                self.dirty = true;
            }
            Keysym::Down => {
                self.rect = self.rect.nudge(0.0, step);
                self.dirty = true;
            }
            Keysym::d | Keysym::D => {
                self.rect = self.rect.resize(step, 0.0);
                self.dirty = true;
            }
            Keysym::a | Keysym::A => {
                self.rect = self.rect.resize(-step, 0.0);
                self.dirty = true;
            }
            Keysym::s | Keysym::S => {
                self.rect = self.rect.resize(0.0, step);
                self.dirty = true;
            }
            Keysym::w | Keysym::W => {
                self.rect = self.rect.resize(0.0, -step);
                self.dirty = true;
            }
            Keysym::_1 => {
                // Bottom-right snap
                self.rect = NormalizedRect {
                    x: (1.0 - self.rect.width).max(0.0),
                    y: (1.0 - self.rect.height).max(0.0),
                    ..self.rect
                }
                .clamped();
                self.dirty = true;
            }
            Keysym::_2 => {
                // Top-right snap
                self.rect = NormalizedRect {
                    x: (1.0 - self.rect.width).max(0.0),
                    y: 0.0,
                    ..self.rect
                }
                .clamped();
                self.dirty = true;
            }
            Keysym::_3 => {
                // Bottom-left snap
                self.rect = NormalizedRect {
                    x: 0.0,
                    y: (1.0 - self.rect.height).max(0.0),
                    ..self.rect
                }
                .clamped();
                self.dirty = true;
            }
            Keysym::_4 => {
                // Top-left snap
                self.rect = NormalizedRect {
                    x: 0.0,
                    y: 0.0,
                    ..self.rect
                }
                .clamped();
                self.dirty = true;
            }
            _ => {}
        }
        if self.dirty {
            self.print_rect();
        }
    }

    fn repeat_key(
        &mut self,
        conn: &WlConnection,
        qh: &QueueHandle<Self>,
        kb: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.press_key(conn, qh, kb, serial, event);
    }

    fn release_key(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl PointerHandler for CalibratorApp {
    fn pointer_frame(
        &mut self,
        _: &WlConnection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let w = f64::from(self.width.max(1));
        let h = f64::from(self.height.max(1));
        for ev in events {
            let nx = (ev.position.0 / w).clamp(0.0, 1.0);
            let ny = (ev.position.1 / h).clamp(0.0, 1.0);
            match ev.kind {
                PointerEventKind::Press { button: 272, .. } => {
                    self.drag_start = Some((nx, ny));
                }
                PointerEventKind::Motion { .. } => {
                    if let Some((sx, sy)) = self.drag_start {
                        let x = sx.min(nx);
                        let y = sy.min(ny);
                        let bw = (nx - sx).abs().max(NormalizedRect::MIN_SPAN);
                        let bh = (ny - sy).abs().max(NormalizedRect::MIN_SPAN);
                        self.rect = NormalizedRect {
                            x,
                            y,
                            width: bw,
                            height: bh,
                        }
                        .clamped();
                        self.dirty = true;
                    }
                }
                PointerEventKind::Release { button: 272, .. } => {
                    if self.drag_start.take().is_some() {
                        self.print_rect();
                    }
                }
                _ => {}
            }
        }
    }
}

delegate_compositor!(CalibratorApp);
delegate_output!(CalibratorApp);
delegate_shm!(CalibratorApp);
delegate_seat!(CalibratorApp);
delegate_keyboard!(CalibratorApp);
delegate_pointer!(CalibratorApp);
delegate_layer!(CalibratorApp);
delegate_registry!(CalibratorApp);

impl ProvidesRegistryState for CalibratorApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

/// Launches the interactive full-screen calibrator on `cfg.source.output`.
///
/// Returns `Ok(Some(rect))` if the user pressed `Enter` to save, or `Ok(None)` on `Esc`/`Q`.
pub fn run_calibrator(cfg: &Config, initial_rect: NormalizedRect) -> Result<Option<NormalizedRect>, String> {
    eprintln!("=== pip-xray Interactive Calibrator ({}) ===", cfg.source.output);
    eprintln!("  Mouse Drag  : draw rectangle around the hardware PIP overlay");
    eprintln!("  Arrow keys  : nudge position (hold Shift for 5x step)");
    eprintln!("  W / A / S / D : shrink/grow height & width (hold Shift for 5x step)");
    eprintln!("  1 / 2 / 3 / 4 : snap Bottom-Right / Top-Right / Bottom-Left / Top-Left");
    eprintln!("  Enter       : save to config.toml    |    Esc / Q : cancel");

    let conn = WlConnection::connect_to_env()
        .map_err(|e| format!("failed to connect to Wayland compositor: {e}"))?;
    let (globals, mut event_queue) =
        registry_queue_init(&conn).map_err(|e| format!("Wayland registry init failed: {e}"))?;
    let qh = event_queue.handle();

    let compositor_state =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor unavailable: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|e| format!("zwlr_layer_shell_v1 unavailable: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm unavailable: {e}"))?;
    let output_state = OutputState::new(&globals, &qh);
    let seat_state = SeatState::new(&globals, &qh);
    let registry_state = RegistryState::new(&globals);

    let init_w = cfg.source.logical_width.max(320) as u32;
    let init_h = cfg.source.logical_height.max(200) as u32;
    let pool = SlotPool::new((init_w as usize) * (init_h as usize) * 4 * 2, &shm)
        .map_err(|e| format!("failed to allocate calibrator SHM pool: {e}"))?;

    let mut app = CalibratorApp {
        registry_state,
        output_state,
        compositor_state,
        seat_state,
        shm,
        pool,
        layer: None,
        keyboard: None,
        pointer: None,
        configured: false,
        width: init_w,
        height: init_h,
        rect: initial_rect.clamped(),
        modifiers: Modifiers::default(),
        drag_start: None,
        dirty: true,
        saved: false,
        exit: false,
    };

    event_queue.roundtrip(&mut app).map_err(|e| e.to_string())?;
    event_queue.roundtrip(&mut app).map_err(|e| e.to_string())?;

    let target_output = app.output_state.outputs().find(|o| {
        app.output_state
            .info(o)
            .and_then(|i| i.name)
            .is_some_and(|n| n.eq_ignore_ascii_case(&cfg.source.output))
    });

    let wl_surface = app.compositor_state.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(
        &qh,
        wl_surface,
        Layer::Overlay,
        Some("pip-xray-calibrator"),
        target_output.as_ref(),
    );
    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer.set_exclusive_zone(-1);
    layer.commit();
    app.layer = Some(layer);

    event_queue.roundtrip(&mut app).map_err(|e| e.to_string())?;
    app.print_rect();

    while !app.exit {
        if app.dirty && app.configured {
            app.draw();
        }
        let _ = conn.flush();
        if let Some(guard) = event_queue.prepare_read() {
            let _ = guard.read();
        }
        if let Err(e) = event_queue.dispatch_pending(&mut app) {
            return Err(format!("calibrator Wayland error: {e}"));
        }
        std::thread::sleep(Duration::from_millis(12));
    }

    Ok(if app.saved { Some(app.rect) } else { None })
}
