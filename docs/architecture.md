<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright (c) 2026 Arafat Zahan (@kuasha420) -->

# Architecture

`pip-xray` is a pure-Rust, zero-GTK Wayland utility that captures the region of a monitor occluded by a hardware Picture-in-Picture (PIP) overlay and projects it onto a free screen corner or secondary display as a borderless, click-through **Magic Window**.

## Crate Split

```text
crates/
├── pip-xray-core/   Pure hermetic engine (zero Wayland/PipeWire/D-Bus dependencies)
│   └── src/
│       ├── geometry.rs   NormalizedRect <-> LogicalRect <-> PixelRect <-> CropInsets
│       ├── config.rs     TOML schema, built-in profiles, multi-monitor slots, validation
│       ├── state.rs      Deterministic RevealStateMachine (peek / xray / pin)
│       ├── cursor.rs     CursorTracker trait, CursorZone hysteresis, KWin JS generator
│       ├── composite.rs  SWAR u32 ARGB8888 compositor, rounded corners, calibrator overlay
│       └── hud.rs        O(1) PerfTracker, bitmap 5x7 monospace HUD bar renderer
└── pip-xray/        Linux Wayland runtime & CLI
    └── src/
        ├── main.rs       Entrypoint, command dispatch, stderr tracing setup
        ├── cli.rs        clap CLI definition
        ├── paths.rs      XDG config & state path resolution
        ├── portal.rs     xdg-desktop-portal ScreenCast v6 (zbus, restore_token)
        ├── capture.rs    Direct PipeWire BGRA/BGRx capture + lock-free triple-buffer mailbox
        ├── tracker.rs    KWin 6 transient script tracker & Hyprland IPC tracker
        ├── ipc.rs        Session D-Bus server & client (org.kuasha.PipXray)
        ├── wayland.rs    zwlr_layer_shell_v1 + wp_viewporter GPU-scaled overlay
        ├── calibrate.rs  Interactive on-screen occlusion frame calibrator
        ├── bench.rs      Offline synthetic BGRA micro-benchmark (`pip-xray bench`)
        ├── probe.rs      Live D-Bus + `/proc` telemetry sampler (`pip-xray ctl probe`)
        └── doctor.rs     Environment & protocol readiness checker (`pip-xray doctor`)
```

## Wayland Layer-Shell & `wp_viewporter`

- Renders onto a **`zwlr_layer_shell_v1`** surface placed on `Layer::Overlay` with `KeyboardInteractivity::None`.
- Sets an **empty `wl_region`** input mask so the Magic Window is **100% click-through** and never steals keyboard or pointer focus.
- Attaches a **`wp_viewporter`** viewport so the SHM buffer stores the native cropped PIP resolution while the Wayland compositor performs hardware-accelerated GPU scaling to the target slot's logical `width x height`.
- Eliminates software `videorate`, `videoscale`, `videoconvert`, and `videocrop` GStreamer elements.

## Lock-Free Triple-Buffered PipeWire BGRA Pipeline

1. `portal.rs` negotiates `xdg-desktop-portal` **ScreenCast v6** with `cursor_mode = Embedded` and persists a `restore_token` so the user approves the PIP monitor only once.
2. `capture.rs` builds a minimal 3-element pipeline: `pipewiresrc ! capsfilter ! appsink`.
   - Requests native `BGRA`/`BGRx` frames directly in Wayland SHM byte order.
   - `appsink` is configured with `drop=true`, `max-buffers=1`, `sync=false`.
3. In the `appsink` callback:
   - If the viewer is hidden (`Xray` idle), frame copying is skipped completely (`capture_active = false`, zero-byte drops).
   - If Ghost Peek is idle outside the PIP zone, frames are rate-limited to `idle_peek_fps` (default `15`). Hovering immediately removes the interval cap (`max_fps`).
   - Only the cropped PIP sub-rectangle rows are copied into a reusable scratch `Vec<u8>`.
4. `FrameMailbox` publishes frames via an **O(1) `Vec` swap** under a sub-microsecond mutex and wakes the Wayland render thread immediately with a `Condvar`. Heavy row copying and compositing run completely unlocked in parallel on separate buffers.

## SWAR ARGB8888 Compositor & Live Telemetry HUD

- `composite_video_frame` uses division-free, auto-vectorizable `u32` SWAR loops:
  - **Opaque fast path (`alpha == 255`):** `px | 0xFF00_0000`.
  - **Translucent path (`0 < alpha < 255`):** packs blue and red in one multiply (`((px & 0x00FF_00FF) * (alpha + 1)) >> 8`) and green separately, matching scalar premultiplication bit-for-bit.
  - **O(w + h) borders & O(r²) corners:** stamps only the border bands and four corner squares instead of branching per interior pixel.
- `hud.rs` renders a floating translucent pill directly above the video frame (separated by a transparent gap) using an embedded 5x7 monospace bitmap font—zero fontconfig/Pango/GTK dependencies.
- `PerfTracker` tracks rolling `capture_fps`, `render_fps`, `frametime_ms`, `capture_ms`, `composite_ms`, and `e2e_ms` in O(1) memory, decaying FPS to `0.0` after 1.2 s of a static screen.

## Zero-Polling Cursor Tracking (KWin 6 Script)

- `render_kwin_tracker_script` generates a minimal transient KWin JavaScript snippet attached to `workspace.cursorPosChanged`.
- Bounding-box and outward exit-hysteresis checks run **inside KWin**; normal pointer movement emits **zero D-Bus traffic**.
- Only a state transition triggers `callDBus("org.kuasha.PipXray", "/PipXray", "org.kuasha.PipXray", "SetInZone", inZone)`.
- The script is automatically unloaded when `pip-xray` exits.

## Session D-Bus Protocol (`org.kuasha.PipXray`)

Object path: `/PipXray`  
Interface: `org.kuasha.PipXray`

| Method | Signature | Description |
| --- | --- | --- |
| `SetInZone` | `(b)` | Invoked by the cursor tracker when entering/exiting the PIP rectangle |
| `Status` | `() -> s` | Returns JSON snapshot of live daemon state and `PerfMetrics` |
| `SetMode` | `(s) -> s` | Sets or cycles reveal mode (`peek`, `xray`, `pin`, `cycle`) |
| `TogglePin` | `() -> s` | Locks/unlocks 100% visibility, remembering prior mode |
| `SetSlot` | `(s) -> s` | Switches projection slot (`next`, `prev`, slot name, or connector) |
| `SetAnchor` | `(s) -> s` | Snaps the active slot to a corner/center (`top-left`, `top-right`, `bottom-left`, `bottom-right`, `center`, `cycle`, aliases `tl`/`tr`/`bl`/`br`) |
| `SetProfile` | `(s) -> s` | Switches occlusion profile (`next` or profile name) |
| `SetHud` | `(s) -> s` | Controls the live telemetry HUD (`on`, `off`, `toggle`) |
| `Quit` | `()` | Gracefully stops the daemon and unloads the cursor tracker |

## Configuration Schema (`config.toml`)

Stored at `$XDG_CONFIG_HOME/pip-xray/config.toml` (typically `~/.config/pip-xray/config.toml`).

- **`[source]`**: `output`, `logical_x`, `logical_y`, `logical_width`, `logical_height`, `scale`, `active_profile`.
- **`active_slot`**: name of the default slot in `[[slots]]`.
- **`[behavior]`**:
  - `default_mode` (`"peek"` | `"xray"` | `"pin"`)
  - `idle_opacity` (`0.0..=1.0`, default `0.16`)
  - `active_opacity` (`0.0..=1.0`, default `1.0`)
  - `exit_grace_ms` (default `350`)
  - `fade_duration_ms` (default `140`)
  - `hysteresis_px` (default `12`)
  - `border_glow` (default `true`)
  - `debug_hud` (default `true`, backward-compatible serde default)
  - `max_fps` (default `60`, `0` = uncapped)
  - `idle_peek_fps` (default `15`, backward-compatible serde default)
- **`[profiles.<name>]`**: `description` + normalized `[profiles.<name>.rect]` (`x`, `y`, `width`, `height` in `[0.0, 1.0]`).
- **`[[slots]]`**: `name`, `output`, `anchor` (`top-left` | `top-right` | `bottom-left` | `bottom-right` | `center`), `margin_x`, `margin_y`, `width`, `height`.
