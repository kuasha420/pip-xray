<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright (c) 2026 Arafat Zahan (@kuasha420) -->

# `pip-xray`

[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021%2B-orange.svg)](https://www.rust-lang.org)
[![Wayland](https://img.shields.io/badge/Wayland-Layer--Shell%20%2B%20PipeWire-blue.svg)](https://wayland.app/protocols/wlr-layer-shell-unstable-v1)

**Rescue the hidden pixels trapped underneath your monitor's hardware Picture-in-Picture (PIP) overlay.**

When a monitor's built-in hardware PIP sits on top of a corner of your Linux display, your GPU still renders the real Linux desktop—and your mouse pointer—*underneath* the PIP glass. `pip-xray` captures only that occluded corner over PipeWire (`xdg-desktop-portal` ScreenCast), tracks when your mouse ducks behind the hardware PIP, and projects a borderless, always-on-top, 100% click-through **Magic Window** onto a free monitor (or free corner of your main screen).

---

## Features

- **Zero-Root Native Wayland Architecture (Pure Rust):**
  - Captures via `xdg-desktop-portal` **ScreenCast v6** (`cursor_mode = Embedded`, persistent `restore_token` — approve the PIP monitor once, reconnect silently forever).
  - Pulls native `BGRA`/`BGRx` frames directly from `pipewiresrc ! capsfilter ! appsink`, copies only the cropped PIP rows completely lock-free into a triple-buffered pipeline (skipping copies when hidden, throttling Ghost Peek idle to `idle_peek_fps = 15` and snapping straight back to `max_fps` on hover), composites with bit-exact SWAR `u32` loops, and lets the Wayland compositor GPU scale via **`wp_viewporter`** (zero software `videorate`/`videoscale`/`videoconvert` stutter).
  - Renders directly to **`zwlr_layer_shell_v1` (`Layer::Overlay`)** with `KeyboardInteractivity::None` and an empty `wl_region` input mask (**100% click-through, zero focus stealing, zero GTK dependency**).
- **Live Debug Telemetry HUD:**
  - Floating translucent telemetry pill rendered directly above the Magic Window (zero extra font/GUI dependencies) showing live mode/zone state, render/capture FPS, frametime (`FT`), end-to-end latency (`E2E`), PipeWire crop duration (`CAP`), compositor blit duration (`CMP`), crop dimensions, and active output. Toggle live via `pip-xray ctl hud toggle` or start without it via `--no-hud` / `behavior.debug_hud = false`.
- **Zero-Polling Event-Driven Cursor Tracking (`CursorTracker` trait):**
  - **KDE Plasma 6 primary backend:** Injects a tiny transient KWin 6 script (`workspace.cursorPosChanged`) that evaluates the PIP bounding box + exit hysteresis inside KWin itself—emitting **zero D-Bus traffic** during normal desktop work and waking in `<1 ms` when your cursor crosses behind the PIP. Automatically unloads on exit.
  - **Extensible trait boundary:** Includes a `HyprlandTracker` IPC backend and hermetic `MockCursorTracker` for sub-second unit tests.
- **3 Live Reveal Modes:**
  - **`peek` (default — Ghost Peek):** Parks at ~16% translucent opacity so you passively see activity under the PIP, smoothly easing to **100% opaque** when your mouse enters the occluded PIP zone (with 350 ms exit grace delay).
  - **`xray` (Hidden X-Ray):** Completely invisible (`0%`, ~0% idle frame commits) until your mouse enters the PIP zone, then snaps to 100%.
  - **`pin`:** Locked 100% visible (turns the hidden PIP quadrant into a continuously projected mini-display on another screen).
- **Instant Multi-Monitor Slot Hot-Swapping (`pip-xray ctl`):**
  - Park on your secondary monitor by default, or hop between configured slots on the fly over session D-Bus (`org.kuasha.PipXray`)—ready to bind to KDE Global Shortcuts.
- **Interactive On-Screen Calibrator (`pip-xray calibrate`):**
  - Draws a glowing calibration frame directly on your PIP monitor supporting mouse click-and-drag and Arrow / `WASD` fine-tuning, saving named profiles (`pip-large`, `pip-medium`, `pip-small`, `pbp-right`) in normalized coordinates.
- **Built-in Diagnostics & Agentic Feedback Loop:**
  - Offline micro-benchmark (`pip-xray bench --json`), environment checker (`pip-xray doctor --json`), and live D-Bus + `/proc` telemetry probe (`pip-xray ctl probe --json`) with explicit SLO exit code `2`.

---

## Requirements (Linux Wayland)

- Wayland compositor with `zwlr_layer_shell_v1` and `wp_viewporter` (KDE Plasma 6 Wayland, Hyprland, Sway, Niri, etc.)
- `xdg-desktop-portal` + compositor portal (`xdg-desktop-portal-kde` / `hyprland` / `wlr`)
- PipeWire + GStreamer (`gstreamer`, `gst-plugins-base`, `gst-plugins-good`, `gst-plugin-pipewire`)
- Rust toolchain (`1.80+`)

---

## Quickstart

```bash
# 1. Build release binary
cargo build --release
install -Dm755 target/release/pip-xray ~/.local/bin/pip-xray

# 2. Generate ~/.config/pip-xray/config.toml (auto-detects KDE outputs via kscreen-doctor)
pip-xray init-config

# 3. Verify environment prerequisites
pip-xray doctor

# 4. Visually hug your monitor's hardware PIP border (drag or Arrow/WASD, Enter to save)
pip-xray calibrate --profile pip-large

# 5. Launch the Magic Window daemon (approve the PIP monitor once in the portal dialog)
pip-xray run --replace
```

---

## CLI Reference

| Command | Description |
| --- | --- |
| `pip-xray run [--mode peek\|xray\|pin] [--slot NAME\|OUTPUT] [--profile NAME] [--reset-token] [--no-hud] [--replace] [--config PATH]` | Launch daemon; `--replace` gracefully stops any existing instance and waits up to 3 s for D-Bus release |
| `pip-xray init-config [--config PATH] [--force]` | Generate default `config.toml`; refuses overwrite without `--force` |
| `pip-xray calibrate [--profile NAME]` | Interactive on-screen occlusion rectangle calibrator |
| `pip-xray bench [--frames N] [--width W] [--height H] [--opacity F] [--no-hud] [--json] [--max-cap-ms F] [--max-cmp-ms F]` | Offline synthetic BGRA micro-benchmark (exits `2` on SLO breach) |
| `pip-xray doctor [--json]` | Check config, portal token, Wayland protocols, GStreamer `pipewiresrc`, portal/tracker D-Bus, and daemon status |
| `pip-xray ctl status` | Print live JSON daemon state (`pid`, `mode`, `active_slot`, `active_anchor`, `opacity`, `perf`, etc.) |
| `pip-xray ctl probe [--samples N] [--interval-ms MS] [--json] [--exercise] [--max-e2e-ms F] [--max-cmp-ms F] [--min-fps F]` | Sample live telemetry + `/proc/<pid>` RSS/threads/CPU% (exits `2` on SLO breach) |
| `pip-xray ctl mode <peek\|xray\|pin\|cycle>` | Set or cycle reveal mode |
| `pip-xray ctl toggle-pin` | Lock/unlock 100% visibility, remembering prior mode |
| `pip-xray ctl slot <next\|prev\|NAME\|OUTPUT>` | Hop Magic Window across configured monitors |
| `pip-xray ctl anchor <top-left\|top-right\|bottom-left\|bottom-right\|center\|cycle>` | Snap Magic Window to a corner/center on the current monitor (aliases: `tl`, `tr`, `bl`, `br`) |
| `pip-xray ctl profile <next\|NAME>` | Switch occlusion profile |
| `pip-xray ctl hud <on\|off\|toggle>` | Toggle live debug telemetry HUD bar |
| `pip-xray ctl quit [--if-running]` | Cleanly stop daemon; `--if-running` exits `0` when absent |

### KDE Global Shortcuts

Bind any of these in **System Settings → Keyboard → Shortcuts**:

| Suggested Shortcut | Command | Effect |
| --- | --- | --- |
| `Meta+Shift+P` | `pip-xray ctl toggle-pin` | Lock/unlock 100% visibility |
| `Meta+Shift+M` | `pip-xray ctl mode cycle` | Cycle `peek -> xray -> pin` |
| `Meta+Shift+S` | `pip-xray ctl slot next` | Hop Magic Window to the next monitor slot |
| `Meta+Shift+A` | `pip-xray ctl anchor cycle` | Snap Magic Window around corners/center on the current monitor |
| `Meta+Shift+O` | `pip-xray ctl profile next` | Cycle occlusion profile (`pip-large`, `pip-medium`, etc.) |
| `Meta+Shift+H` | `pip-xray ctl hud toggle` | Show/hide the live debug telemetry HUD pill |

### Diagnostics & Agentic Feedback Loop

```bash
# Offline benchmark with p95 SLO gates
pip-xray bench --frames 120 --width 1543 --height 654 --json \
  --max-cap-ms 2.0 --max-cmp-ms 3.0

# Environment readiness check
pip-xray doctor --json

# Read-only live daemon telemetry probe
pip-xray ctl probe --samples 6 --interval-ms 500 --json

# Full automated gate (tests + clippy -D warnings + release build + bench --json)
./scripts/agent-feedback.sh --offline
./scripts/agent-feedback.sh --live
```

See [docs/agent-feedback-loop.md](docs/agent-feedback-loop.md) for JSON schemas and SLO semantics.

### Optional Systemd User Service

```bash
install -Dm644 contrib/pip-xray.service ~/.config/systemd/user/pip-xray.service
systemctl --user daemon-reload
systemctl --user enable --now pip-xray.service
```

---

## Documentation & Architecture

- [docs/architecture.md](docs/architecture.md) — Layer-Shell/`wp_viewporter`, triple-buffered PipeWire pipeline, SWAR compositor, KWin script, D-Bus protocol, and TOML schema
- [docs/agent-feedback-loop.md](docs/agent-feedback-loop.md) — `bench`, `doctor`, `ctl probe`, and `scripts/agent-feedback.sh`
- [CHANGELOG.md](CHANGELOG.md) — release history

```text
crates/
├── pip-xray-core/   Pure hermetic engine (geometry, TOML config, reveal state machine,
│                    CursorTracker trait, KWin JS generator, SWAR compositor, HUD/telemetry)
└── pip-xray/        Wayland Layer-Shell viewer & calibrator, Portal ScreenCast v6 (zbus),
                     GStreamer PipeWire crop pipeline, KWin/Hyprland trackers, D-Bus IPC,
                     bench/doctor/probe diagnostics
```

### Verification

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
./scripts/agent-feedback.sh --offline
```

---

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE).
