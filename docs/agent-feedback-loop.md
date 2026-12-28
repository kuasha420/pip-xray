<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright (c) 2026 Arafat Zahan (@kuasha420) -->

# Agentic Feedback Loop

`pip-xray` includes built-in, zero-GUI diagnostics, offline micro-benchmarks, and live D-Bus telemetry probing so both humans and coding agents can measure changes deterministically and fail fast on performance or environment regressions.

## Commands

### 1. Offline Micro-Benchmark (`pip-xray bench`)

Exercises the real `copy_strided_crop_into` + `composite_video_frame` + `draw_hud_bar` + `PerfTracker` hot path on synthetic BGRA frames with **zero Wayland, PipeWire, or D-Bus dependency**.

```bash
pip-xray bench --frames 120 --width 1543 --height 654 --json \
  --max-cap-ms 2.0 --max-cmp-ms 3.0
```

JSON fields:

- `frames`, `width`, `height`, `opacity`, `hud`
- `cap_avg_ms`, `cap_p95_ms`
- `cmp_avg_ms`, `cmp_p95_ms`
- `total_avg_ms`, `est_max_fps`
- `slo_pass` (`false` exits with code **`2`**)

### 2. Environment Doctor (`pip-xray doctor`)

Verifies all runtime prerequisites without modifying system state:

- `config` (file exists and validates cleanly)
- `portal_restore_token` (persistent ScreenCast token presence)
- `wayland_session` (`WAYLAND_DISPLAY`)
- `zwlr_layer_shell_v1` and `wp_viewporter` compositor protocols
- `gstreamer_pipewiresrc` plugin availability
- `screencast_portal` D-Bus reachability
- `cursor_tracker` (KWin / Hyprland backend reachability)
- `daemon_status` (whether `org.kuasha.PipXray` is currently registered)

```bash
pip-xray doctor --json
```

JSON fields: `{ ok, checks: [{ name, status, required, detail }] }`. Exits `0` when all required prerequisites pass.

### 3. Live Daemon Probe (`pip-xray ctl probe`)

Samples a running daemon over session D-Bus (`org.kuasha.PipXray.Status`) and reads `/proc/<pid>/status` (`VmRSS`, `Threads`) and `/proc/<pid>/stat` (delta CPU% over the sampling window) using pure Rust (zero `ps` dependency).

```bash
# Read-only live probe
pip-xray ctl probe --samples 6 --interval-ms 500 --json

# Active transition probe (exercises pin/hud states and ALWAYS restores initial state on exit/error)
pip-xray ctl probe --samples 6 --interval-ms 500 --exercise \
  --max-e2e-ms 10.0 --max-cmp-ms 4.0 --min-fps 10.0 --json
```

JSON fields:

- `samples`: raw `DaemonStatus` snapshots
- `summary`: `{ sample_count, render_fps, capture_fps, frametime_ms, capture_ms, composite_ms, e2e_ms }` where each metric contains `{ min, avg, p95, max }`
- `process`: `{ pid, rss_kb, threads, cpu_pct }` (tolerates pre-restart daemons without `pid`)
- `exercised`, `slo_pass`, `slo_failures` (SLO breach exits with code **`2`**)

### 4. Race-Free Lifecycle Control

```bash
# Gracefully replace a running daemon (calls Quit and polls D-Bus up to 3 s)
pip-xray run --replace

# Stop only if running (exits 0 with "pip-xray is not running" when absent)
pip-xray ctl quit --if-running
```

## Automated Wrapper Script (`scripts/agent-feedback.sh`)

```bash
# Offline gate: unit/contract tests + clippy -D warnings + release build + bench --json
./scripts/agent-feedback.sh --offline

# Live gate: everything in --offline plus doctor --json and read-only ctl probe --json
./scripts/agent-feedback.sh --live
```

The script runs with `set -euo pipefail` and no bare `|| true` masking. Any test, lint, build, doctor, or SLO failure exits non-zero immediately.
