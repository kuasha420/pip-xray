<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright (c) 2026 Arafat Zahan (@kuasha420) -->

# Changelog

All notable changes to `pip-xray` are documented in this file.

## [0.1.0] - 2026-12-28

Initial MVP release of `pip-xray`, a zero-GTK native Wayland PIP liberator written in pure Rust.

### Added
- **Zero-Root Wayland Overlay & GPU Scaling:**
  - `zwlr_layer_shell_v1` (`Layer::Overlay`, `KeyboardInteractivity::None`) with empty `wl_region` input mask for 100% click-through rendering.
  - `wp_viewporter` hardware-accelerated scaling from native cropped PipeWire resolution to target slot logical dimensions.
- **Lock-Free Triple-Buffered PipeWire Capture:**
  - `xdg-desktop-portal` ScreenCast v6 integration with `cursor_mode = Embedded` and persistent `restore_token`.
  - Direct `pipewiresrc ! capsfilter ! appsink` native `BGRA`/`BGRx` capture with per-row cropping, zero-byte drops when hidden in `xray` mode, and `idle_peek_fps` throttling (default `15`) while idle in `peek` mode.
- **SWAR ARGB8888 Compositor & Debug Telemetry HUD:**
  - Bit-exact division-free `u32` SWAR premultiplication, O(w + h) glowing status borders, and O(r²) rounded corner masking.
  - Built-in translucent telemetry HUD pill (`XRAY [mode|zone] FPS FT E2E CAP CMP WxH OUTPUT`) using a zero-dependency 5x7 monospace bitmap font and O(1) rolling `PerfTracker` with stale-screen FPS decay.
- **Zero-Polling Event-Driven Cursor Tracking:**
  - `CursorTracker` trait with KDE Plasma 6 transient KWin script backend (`workspace.cursorPosChanged`), Hyprland IPC backend, and hermetic `MockCursorTracker`.
- **Reveal Modes & Session D-Bus Control (`org.kuasha.PipXray`):**
  - `peek` (Ghost Peek), `xray` (Hidden X-Ray), and `pin` modes with cubic ease-out fades and exit grace hysteresis.
  - `pip-xray ctl` subcommands (`status`, `probe`, `mode`, `toggle-pin`, `slot`, `anchor`, `profile`, `hud`, `quit`) and interactive on-screen calibrator (`pip-xray calibrate`).
- **Diagnostics, Benchmarks & Agentic Feedback Loop:**
  - `pip-xray run --replace` and `pip-xray ctl quit --if-running` for race-free daemon lifecycle management.
  - `pip-xray bench`, `pip-xray ctl probe`, `pip-xray doctor`, and `scripts/agent-feedback.sh` for offline and live SLO verification.
- **Hermetic Test Suite & Documentation:**
  - Unit and contract test suites covering geometry, TOML backward compatibility, reveal state machine, compositor/HUD invariants, cursor hysteresis, and CLI contracts.
  - Architecture guide (`docs/architecture.md`), agent feedback loop guide (`docs/agent-feedback-loop.md`), and updated `README.md`.
