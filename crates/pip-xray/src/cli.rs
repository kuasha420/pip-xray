// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Command-line interface definitions for `pip-xray`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Wayland PIP liberator: X-ray peek and project occluded pixels hidden behind
/// a monitor's hardware Picture-in-Picture overlay.
#[derive(Debug, Parser)]
#[command(
    name = "pip-xray",
    version,
    about,
    long_about = "Wayland PIP liberator: captures the region occluded behind a monitor's \
                  hardware Picture-in-Picture overlay via XDG Desktop Portal + PipeWire, \
                  composites it with a SWAR u32 ARGB8888 pipeline, and projects it onto any \
                  output using zwlr_layer_shell_v1 and wp_viewporter GPU scaling.",
    after_help = "Examples:\n  \
                  pip-xray doctor\n  \
                  pip-xray init-config\n  \
                  pip-xray calibrate\n  \
                  pip-xray run --replace\n  \
                  pip-xray bench --json\n  \
                  pip-xray ctl probe --json"
)]
pub struct Cli {
    /// Override config file path (defaults to ~/.config/pip-xray/config.toml).
    #[arg(short, long, global = true)]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Start the pip-xray Wayland overlay daemon (Portal ScreenCast + Layer-Shell + KWin tracker).
    #[command(
        long_about = "Starts the pip-xray overlay daemon: claims org.kuasha.PipXray on session \
                      D-Bus, opens a persistent Portal ScreenCast PipeWire stream, attaches the \
                      zero-polling cursor tracker, and renders via Layer-Shell + wp_viewporter.",
        after_help = "Examples:\n  \
                      pip-xray run\n  \
                      pip-xray run --replace --mode peek\n  \
                      pip-xray run --reset-token --no-hud"
    )]
    Run {
        /// Override initial reveal mode (peek, xray, or pin).
        #[arg(long)]
        mode: Option<String>,
        /// Override initial target projection slot name or Wayland output (e.g., right, main, DP-3).
        #[arg(long)]
        slot: Option<String>,
        /// Override initial occlusion profile name (e.g., pip-large, pip-small, pbp-right).
        #[arg(long)]
        profile: Option<String>,
        /// Discard saved ScreenCast restore_token and re-prompt the portal picker.
        #[arg(long)]
        reset_token: bool,
        /// Hide the debug telemetry HUD bar above the Magic Window.
        #[arg(long)]
        no_hud: bool,
        /// Gracefully stop any running pip-xray daemon (waiting up to 3s for D-Bus release) before starting.
        #[arg(long)]
        replace: bool,
    },

    /// Launch interactive full-screen Layer-Shell calibrator on the PIP source monitor.
    #[command(
        long_about = "Opens an interactive full-screen Layer-Shell overlay on the configured PIP \
                      source monitor so you can drag/resize the occlusion rectangle to hug the \
                      hardware Picture-in-Picture border and save it to config.toml.",
        after_help = "Examples:\n  \
                      pip-xray calibrate\n  \
                      pip-xray calibrate --profile pip-small"
    )]
    Calibrate {
        /// Profile name to calibrate and save (defaults to source.active_profile).
        #[arg(long)]
        profile: Option<String>,
    },

    /// Generate ~/.config/pip-xray/config.toml (auto-detecting live KDE outputs when available).
    #[command(
        long_about = "Writes an initial TOML configuration file. When KDE kscreen-doctor is \
                      available, enabled monitors and their logical positions/scales are \
                      auto-detected into source and projection slots.",
        after_help = "Examples:\n  \
                      pip-xray init-config\n  \
                      pip-xray init-config --force --config /tmp/pip-xray.toml"
    )]
    InitConfig {
        /// Overwrite existing config.toml if present.
        #[arg(long)]
        force: bool,
    },

    /// Run offline, zero-Wayland compositor micro-benchmark on synthetic BGRA frames.
    #[command(
        long_about = "Hermetic offline micro-benchmark exercising copy_strided_crop_into, \
                      composite_video_frame, draw_hud_bar, and PerfTracker on synthetic BGRA \
                      frames without requiring Wayland, PipeWire, or D-Bus. Exits with code 2 \
                      when any provided --max-*-ms p95 SLO threshold is exceeded.",
        after_help = "Examples:\n  \
                      pip-xray bench\n  \
                      pip-xray bench --frames 60 --width 1543 --height 654 --json\n  \
                      pip-xray bench --no-hud --max-cap-ms 1.0 --max-cmp-ms 2.0 --json"
    )]
    Bench {
        /// Number of synthetic frames to benchmark.
        #[arg(long, default_value_t = 120)]
        frames: u32,
        /// Synthetic cropped frame width in pixels.
        #[arg(long, default_value_t = 1543)]
        width: u32,
        /// Synthetic cropped frame height in pixels.
        #[arg(long, default_value_t = 654)]
        height: u32,
        /// Compositor opacity in [0.0, 1.0].
        #[arg(long, default_value_t = 1.0)]
        opacity: f32,
        /// Disable HUD bar rendering during the benchmark.
        #[arg(long)]
        no_hud: bool,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
        /// Fail with exit code 2 if capture crop p95 latency exceeds this threshold (ms).
        #[arg(long)]
        max_cap_ms: Option<f32>,
        /// Fail with exit code 2 if composite+HUD p95 latency exceeds this threshold (ms).
        #[arg(long)]
        max_cmp_ms: Option<f32>,
    },

    /// Check runtime prerequisites (config, portal token, Wayland protocols, GStreamer, tracker, daemon).
    #[command(
        long_about = "Checks config validity, saved portal restore_token, WAYLAND_DISPLAY and \
                      zwlr_layer_shell_v1 / wp_viewporter globals, GStreamer pipewiresrc, \
                      xdg-desktop-portal ScreenCast D-Bus reachability, KWin/Hyprland cursor \
                      tracker availability, and live org.kuasha.PipXray daemon status.",
        after_help = "Examples:\n  \
                      pip-xray doctor\n  \
                      pip-xray doctor --json"
    )]
    Doctor {
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },

    /// Control or probe a running pip-xray daemon over session D-Bus (ideal for KDE Global Shortcuts).
    #[command(
        long_about = "Sends live control commands or samples telemetry from a running pip-xray \
                      daemon registered at org.kuasha.PipXray on the session D-Bus.",
        after_help = "Examples:\n  \
                      pip-xray ctl status\n  \
                      pip-xray ctl toggle-pin\n  \
                      pip-xray ctl slot next\n  \
                      pip-xray ctl probe --samples 6 --interval-ms 500 --json\n  \
                      pip-xray ctl quit --if-running"
    )]
    Ctl {
        #[command(subcommand)]
        action: CtlAction,
    },
}

#[derive(Debug, Subcommand)]
pub enum CtlAction {
    /// Query running daemon state (JSON).
    #[command(long_about = "Queries org.kuasha.PipXray.Status and prints formatted JSON \
                            including pid, mode, slot, profile, opacity, HUD state, and perf metrics.")]
    Status,

    /// Sample live daemon telemetry and /proc/<pid> stats over time.
    #[command(
        long_about = "Polls org.kuasha.PipXray.Status over session D-Bus and reads pure-Rust \
                      /proc/<pid>/status and /proc/<pid>/stat (RSS, threads, delta CPU%). \
                      In --exercise mode, snapshots initial mode/hud, tests pin & hud \
                      transitions, and always restores the initial state even on error. \
                      Exits with code 2 when any SLO threshold fails.",
        after_help = "Examples:\n  \
                      pip-xray ctl probe\n  \
                      pip-xray ctl probe --samples 6 --interval-ms 500 --json\n  \
                      pip-xray ctl probe --exercise --max-e2e-ms 15.0 --min-fps 30.0 --json"
    )]
    Probe {
        /// Number of Status samples to collect.
        #[arg(long, default_value_t = 6)]
        samples: u32,
        /// Delay between samples in milliseconds.
        #[arg(long, default_value_t = 500)]
        interval_ms: u64,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
        /// Exercise pin and hud transitions during the probe, then restore initial state.
        #[arg(long)]
        exercise: bool,
        /// Fail with exit code 2 if e2e_ms p95 exceeds this threshold (ms).
        #[arg(long)]
        max_e2e_ms: Option<f32>,
        /// Fail with exit code 2 if composite_ms p95 exceeds this threshold (ms).
        #[arg(long)]
        max_cmp_ms: Option<f32>,
        /// Fail with exit code 2 if average render_fps falls below this threshold.
        #[arg(long)]
        min_fps: Option<f32>,
    },

    /// Set or cycle reveal mode: peek | xray | pin | cycle.
    #[command(after_help = "Example: pip-xray ctl mode cycle")]
    Mode { target: String },

    /// Toggle Pin (100% locked) on/off, restoring prior Peek/X-Ray mode.
    TogglePin,

    /// Switch projection slot: next | prev | <slot-name> | <output-name>.
    #[command(after_help = "Example: pip-xray ctl slot next")]
    Slot { target: String },

    /// Snap active slot to a corner/edge: top-left | top-right | bottom-left | bottom-right | center | cycle.
    #[command(
        long_about = "Updates the active projection slot's zwlr_layer_shell_v1 corner/edge \
                      anchor live without restarting. Accepts top-left (tl), top-right (tr), \
                      bottom-right (br), bottom-left (bl), center, or cycle.",
        after_help = "Examples:\n  \
                      pip-xray ctl anchor top-right\n  \
                      pip-xray ctl anchor bl\n  \
                      pip-xray ctl anchor cycle"
    )]
    Anchor { target: String },

    /// Switch occlusion profile: next | <profile-name>.
    #[command(after_help = "Example: pip-xray ctl profile pip-small")]
    Profile { target: String },

    /// Toggle or set the debug telemetry HUD bar: on | off | toggle.
    #[command(after_help = "Example: pip-xray ctl hud toggle")]
    Hud { target: String },

    /// Gracefully stop the running pip-xray daemon.
    #[command(
        long_about = "Calls Quit on org.kuasha.PipXray. With --if-running, prints \
                      \"pip-xray is not running\" and exits 0 if no daemon owns the D-Bus name.",
        after_help = "Examples:\n  \
                      pip-xray ctl quit\n  \
                      pip-xray ctl quit --if-running"
    )]
    Quit {
        /// Exit 0 silently with "pip-xray is not running" when no daemon is active.
        #[arg(long)]
        if_running: bool,
    },
}
