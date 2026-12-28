// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Fast, strictly hermetic MVP contract tests for `pip-xray-core`.

use pip_xray_core::composite::{composite_video_frame, FrameStyle};
use pip_xray_core::hud::fit_hud_scale;
use pip_xray_core::{
    draw_hud_bar, format_hud_line, render_kwin_tracker_script, BehaviorConfig, Config,
    CursorEvent, CursorTracker, CursorZone, LogicalOutput, LogicalRect, MockCursorTracker,
    NormalizedRect, PerfMetrics, PerfTracker, RevealMode, RevealStateMachine,
};

#[test]
fn backward_compatible_toml_defaults_debug_hud_and_idle_peek_fps() {
    let legacy_toml = r#"
active_slot = "right"

[source]
output = "DP-1"
logical_x = 1280
logical_y = 0
logical_width = 1720
logical_height = 720
scale = 2.0
active_profile = "pip-large"

[behavior]
default_mode = "peek"
idle_opacity = 0.16
active_opacity = 1.0
exit_grace_ms = 350
fade_duration_ms = 140
hysteresis_px = 12
border_glow = true
max_fps = 60

[profiles.pip-large]
description = "Legacy PIP Large"
[profiles.pip-large.rect]
x = 0.515
y = 0.470
width = 0.485
height = 0.475

[[slots]]
name = "right"
output = "HDMI-A-1"
anchor = "bottom-left"
margin_x = 24
margin_y = 24
width = 820
height = 360
"#;

    let cfg = Config::from_toml(legacy_toml).expect("legacy TOML without new fields must load");
    assert!(cfg.behavior.debug_hud, "debug_hud must default to true");
    assert_eq!(
        cfg.behavior.idle_peek_fps, 15,
        "idle_peek_fps must default to 15"
    );
    assert_eq!(cfg.active_slot().expect("slot").name, "right");
    assert_eq!(cfg.active_profile().expect("profile").rect.x, 0.515);
}

#[test]
fn reveal_state_machine_full_peek_xray_and_pin_contracts() {
    // 1. Peek: idle -> enter -> active -> exit grace -> fade back
    let peek_cfg = BehaviorConfig {
        default_mode: RevealMode::Peek,
        idle_opacity: 0.16,
        active_opacity: 1.0,
        exit_grace_ms: 350,
        fade_duration_ms: 140,
        ..BehaviorConfig::default()
    };
    let mut peek = RevealStateMachine::new(&peek_cfg, 0);
    let s0 = peek.tick(0);
    assert_eq!(s0.mode, RevealMode::Peek);
    assert!((s0.opacity - 0.16).abs() < 1e-4);
    assert!(!s0.cursor_in_zone);
    assert!(!s0.revealed);
    assert!(s0.should_commit);

    peek.on_cursor_entered(100);
    let mid = peek.tick(170);
    assert!(mid.cursor_in_zone);
    assert!(mid.revealed);
    assert!(mid.animating);
    assert!(mid.opacity > 0.16 && mid.opacity < 1.0);

    let full = peek.tick(240);
    assert!((full.opacity - 1.0).abs() < 1e-4);
    assert!(!full.animating);
    assert!(full.should_commit);

    peek.on_cursor_exited(500);
    let during_grace = peek.tick(849);
    assert!(!during_grace.cursor_in_zone);
    assert!(during_grace.revealed);
    assert!((during_grace.opacity - 1.0).abs() < 1e-4);

    let fading_down = peek.tick(920);
    assert!(!fading_down.revealed);
    assert!(fading_down.animating);
    assert!(fading_down.opacity < 1.0 && fading_down.opacity > 0.16);

    let settled = peek.tick(1000);
    assert!((settled.opacity - 0.16).abs() < 1e-4);
    assert!(!settled.animating);

    // 2. Xray: idle zero-commit -> enter -> active -> exit zero-commit
    let xray_cfg = BehaviorConfig {
        default_mode: RevealMode::Xray,
        idle_opacity: 0.16,
        active_opacity: 1.0,
        exit_grace_ms: 0,
        fade_duration_ms: 100,
        ..BehaviorConfig::default()
    };
    let mut xray = RevealStateMachine::new(&xray_cfg, 0);
    let x_idle = xray.tick(0);
    assert_eq!(x_idle.opacity, 0.0);
    assert!(!x_idle.should_commit);
    assert!(!x_idle.animating);

    xray.on_cursor_entered(200);
    assert!(xray.tick(210).should_commit);
    assert!((xray.tick(300).opacity - 1.0).abs() < 1e-4);

    xray.on_cursor_exited(400);
    assert!(xray.tick(450).should_commit);
    let x_hidden = xray.tick(500);
    assert_eq!(x_hidden.opacity, 0.0);
    assert!(!x_hidden.should_commit);

    // 3. Pin toggle memory restores prior mode (both Peek and Xray)
    assert_eq!(xray.toggle_pin(600), RevealMode::Pin);
    assert!((xray.tick(700).opacity - 1.0).abs() < 1e-4);
    assert_eq!(xray.toggle_pin(800), RevealMode::Xray);
    assert!((xray.tick(900).opacity - 0.0).abs() < 1e-4);

    assert_eq!(peek.toggle_pin(1100), RevealMode::Pin);
    assert!((peek.tick(1240).opacity - 1.0).abs() < 1e-4);
    assert_eq!(peek.toggle_pin(1300), RevealMode::Peek);
    assert!((peek.tick(1440).opacity - 0.16).abs() < 1e-4);
}

#[test]
fn geometry_accuracy_across_1x_and_2x_hidpi_multi_monitor_layouts() {
    let norm = NormalizedRect::new(0.515, 0.470, 0.485, 0.475).expect("valid norm rect");

    // 1x 1920x1080 monitor at origin (0, 0)
    let out_1x = LogicalOutput {
        name: "HDMI-A-1".into(),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
        scale: 1.0,
    };
    let lr_1x = norm.to_logical_rect(&out_1x);
    let px_1x = norm.to_pixel_rect(1920, 1080);
    let insets_1x = norm.to_crop_insets(1920, 1080);
    assert_eq!(lr_1x.x, px_1x.x);
    assert_eq!(lr_1x.y, px_1x.y);
    assert_eq!(lr_1x.width, px_1x.width as i32);
    assert_eq!(lr_1x.height, px_1x.height as i32);
    let (cw1, ch1) = insets_1x.output_size(1920, 1080);
    assert_eq!((cw1, ch1), (px_1x.width, px_1x.height));
    assert_eq!(insets_1x.left + cw1 as i32 + insets_1x.right, 1920);
    assert_eq!(insets_1x.top + ch1 as i32 + insets_1x.bottom, 1080);

    // 2x HiDPI 3440x1440 monitor offset at (1280, -720) in a multi-monitor stack
    let out_2x = LogicalOutput {
        name: "DP-1".into(),
        x: 1280,
        y: -720,
        width: 1720,
        height: 720,
        scale: 2.0,
    };
    let lr_2x = norm.to_logical_rect(&out_2x);
    let px_2x = norm.to_pixel_rect(3440, 1440);
    let insets_2x = norm.to_crop_insets(3440, 1440);
    let (cw2, ch2) = insets_2x.output_size(3440, 1440);
    assert_eq!((cw2, ch2), (1668, 684));
    assert_eq!((px_2x.width, px_2x.height), (1668, 684));
    assert_eq!(insets_2x.left + cw2 as i32 + insets_2x.right, 3440);
    assert_eq!(insets_2x.top + ch2 as i32 + insets_2x.bottom, 1440);

    // Logical bounds scale by 1/2 relative to physical pixels and stay offset by monitor origin
    assert_eq!(lr_2x.x, out_2x.x + (0.515 * 1720.0_f64).round() as i32);
    assert_eq!(lr_2x.y, out_2x.y + (0.470 * 720.0_f64).round() as i32);
    assert!(lr_2x.contains(lr_2x.x, lr_2x.y));
    assert!(lr_2x.contains(lr_2x.right() - 1, lr_2x.bottom() - 1));
    assert!(!lr_2x.contains(lr_2x.right(), lr_2x.bottom()));
    assert!(!lr_2x.contains(lr_2x.x - 1, lr_2x.y));
}

#[test]
fn compositor_and_hud_invariants_across_wide_and_narrow_crops() {
    for (w, h, hud_h) in [(1668u32, 684u32, 54u32), (480u32, 240u32, 36u32)] {
        let src = vec![0x80u8; (w * h * 4) as usize];
        let mut dst = vec![0x55u8; (w * h * 4) as usize];

        for opacity in [0.0f32, 0.16, 0.5, 1.0] {
            let corner_radius = 12;
            composite_video_frame(
                &src,
                &mut dst,
                w,
                h,
                FrameStyle {
                    opacity,
                    mode: RevealMode::Peek,
                    revealed: opacity >= 0.99,
                    border_glow: true,
                    corner_radius,
                },
            );

            if opacity == 0.0 {
                assert!(
                    dst.iter().all(|&b| b == 0),
                    "opacity 0.0 must clear {w}x{h} to transparent"
                );
            } else {
                // Outer corner pixel (0, 0) must be masked transparent by rounded corners
                assert_eq!(
                    &dst[0..4],
                    &[0, 0, 0, 0],
                    "rounded corner must mask (0,0) for {w}x{h} opacity={opacity}"
                );
                let expected_alpha = (opacity * 255.0).round() as u8;
                let center = ((h as usize / 2) * w as usize + (w as usize / 2)) * 4;
                assert_eq!(
                    dst[center + 3],
                    expected_alpha,
                    "center alpha mismatch for {w}x{h} opacity={opacity}"
                );
            }
        }

        // HUD bar invariants: gap cleared, pill rendered, glyph scale fits width
        let gap = 8u32;
        let mut hud_buf = vec![0xCCu8; (w * (hud_h + gap) * 4) as usize];
        let metrics = PerfMetrics {
            capture_fps: 60.0,
            render_fps: 60.0,
            frametime_ms: 16.7,
            capture_ms: 0.25,
            composite_ms: 0.45,
            e2e_ms: 1.1,
            crop_width: w,
            crop_height: h,
        };
        let line = format_hud_line("peek", true, "HDMI-A-1", &metrics);
        let scale = fit_hud_scale(w as usize, hud_h as usize, line.len());
        assert!((1..=5).contains(&scale));
        draw_hud_bar(&mut hud_buf, w, hud_h, gap, &line, 0.16, false);
        let gap_start = (w * hud_h * 4) as usize;
        assert!(hud_buf[gap_start..].iter().all(|&b| b == 0));
        assert!(hud_buf[..gap_start].iter().any(|&b| b > 0));
    }
}

#[test]
fn perf_tracker_decays_stale_screen_fps_to_zero() {
    let mut pt = PerfTracker::new();
    for i in 0..40u64 {
        let t = 500_000 + i * 16_667;
        pt.record_capture(t, 180, 1668, 684);
        pt.record_render(t + 250, 320, Some(500));
    }
    let active = pt.snapshot();
    assert!(active.capture_fps > 50.0);
    assert!(active.render_fps > 50.0);
    assert_eq!(active.crop_width, 1668);
    assert_eq!(active.crop_height, 684);

    // 2.0s without new frames clears rolling FPS to 0.0
    pt.decay_if_stale(3_500_000);
    let stale = pt.snapshot();
    assert_eq!(stale.capture_fps, 0.0);
    assert_eq!(stale.render_fps, 0.0);
}

#[test]
fn mock_cursor_tracker_hysteresis_and_kwin_script_embedding() {
    let rect = LogicalRect {
        x: 2166,
        y: 338,
        width: 834,
        height: 342,
    };
    let zone = CursorZone {
        rect,
        hysteresis_px: 12,
    };
    let mut tracker = MockCursorTracker::new(zone);

    // Just outside left edge: no enter
    tracker.move_to(2165, 400);
    assert_eq!(tracker.try_recv(), None);

    // Enter zone
    tracker.move_to(2166, 400);
    assert_eq!(tracker.try_recv(), Some(CursorEvent::EnteredZone));

    // Move inside hysteresis margin (12px outside): stays in zone
    tracker.move_to(2154, 400);
    assert_eq!(tracker.try_recv(), None);

    // Cross beyond hysteresis margin: exits
    tracker.move_to(2153, 400);
    assert_eq!(tracker.try_recv(), Some(CursorEvent::ExitedZone));

    // Re-enter after exit
    tracker.move_to(2500, 500);
    assert_eq!(tracker.try_recv(), Some(CursorEvent::EnteredZone));

    // Verify KWin script embeds exact bounds, expanded hysteresis bounds, and D-Bus target
    let js = render_kwin_tracker_script("org.kuasha.PipXray", "/PipXray", "org.kuasha.PipXray", zone);
    assert!(js.contains("var rx0 = 2166, ry0 = 338, rx1 = 3000, ry1 = 680;"));
    assert!(js.contains("var ex0 = 2154, ey0 = 326, ex1 = 3012, ey1 = 692;"));
    assert!(js.contains(
        r#"callDBus("org.kuasha.PipXray", "/PipXray", "org.kuasha.PipXray", "SetInZone", inZone);"#
    ));
    assert!(js.contains("workspace.cursorPosChanged.connect(checkCursor);"));
}
