// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! `pip-xray` CLI entrypoint: Wayland PIP liberator daemon, calibrator, diagnostics, and D-Bus controller.

mod bench;
mod calibrate;
mod capture;
mod cli;
mod doctor;
mod ipc;
mod paths;
mod portal;
mod probe;
mod tracker;
mod wayland;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use clap::Parser;
use pip_xray_core::{CursorTracker, CursorZone, OcclusionProfile, RevealMode};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;
use zbus::connection::Builder as ConnectionBuilder;

use crate::bench::BenchArgs;
use crate::capture::{CapturePipeline, FrameMailbox};
use crate::cli::{Cli, Commands, CtlAction};
use crate::ipc::{
    quit_daemon, replace_existing_daemon, send_ctl_call, DaemonStatus, PipXrayIpc, DBUS_INTERFACE,
    DBUS_PATH, DBUS_SERVICE,
};
use crate::paths::{
    default_config_path, detect_initial_config, load_config, load_portal_state, save_config,
    save_portal_state, PortalState,
};
use crate::portal::open_screencast;
use crate::probe::ProbeArgs;
use crate::tracker::{HyprlandTracker, KWinScriptTracker};

const EXIT_SLO_FAIL: u8 = 2;

enum CmdOutcome {
    Ok,
    SloFailed,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(default_config_path);

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            error!("Failed to initialize Tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    let result = match cli.command {
        Commands::InitConfig { force } => cmd_init_config(&cfg_path, force).map(|()| CmdOutcome::Ok),
        Commands::Calibrate { profile } => {
            cmd_calibrate(&cfg_path, profile.as_deref()).map(|()| CmdOutcome::Ok)
        }
        Commands::Bench {
            frames,
            width,
            height,
            opacity,
            no_hud,
            json,
            max_cap_ms,
            max_cmp_ms,
        } => cmd_bench(&BenchArgs {
            frames,
            width,
            height,
            opacity,
            no_hud,
            json,
            max_cap_ms,
            max_cmp_ms,
        }),
        Commands::Doctor { json } => rt.block_on(cmd_doctor(&cfg_path, json)),
        Commands::Ctl { action } => rt.block_on(cmd_ctl(action)),
        Commands::Run {
            mode,
            slot,
            profile,
            reset_token,
            no_hud,
            replace,
        } => cmd_run(
            &rt,
            &cfg_path,
            mode.as_deref(),
            slot.as_deref(),
            profile.as_deref(),
            reset_token,
            no_hud,
            replace,
        )
        .map(|()| CmdOutcome::Ok),
    };

    match result {
        Ok(CmdOutcome::Ok) => ExitCode::SUCCESS,
        Ok(CmdOutcome::SloFailed) => ExitCode::from(EXIT_SLO_FAIL),
        Err(e) => {
            error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_init_config(cfg_path: &std::path::Path, force: bool) -> Result<(), String> {
    if cfg_path.exists() && !force {
        return Err(format!(
            "config already exists at '{}' (pass --force to overwrite)",
            cfg_path.display()
        ));
    }
    let cfg = detect_initial_config();
    save_config(cfg_path, &cfg)?;
    println!("Wrote initial config to {}", cfg_path.display());
    println!(
        "  Source PIP monitor: {} ({}x{} @ {},{}, scale {})",
        cfg.source.output,
        cfg.source.logical_width,
        cfg.source.logical_height,
        cfg.source.logical_x,
        cfg.source.logical_y,
        cfg.source.scale
    );
    for s in &cfg.slots {
        println!(
            "  Projection slot '{}': {} ({:?}, {}x{})",
            s.name, s.output, s.anchor, s.width, s.height
        );
    }
    println!("Next: run `pip-xray calibrate` to hug your monitor's hardware PIP border, then `pip-xray run`.");
    Ok(())
}

fn cmd_calibrate(cfg_path: &std::path::Path, profile_arg: Option<&str>) -> Result<(), String> {
    let mut cfg = load_config(cfg_path)?;
    let profile_name = profile_arg.map_or_else(
        || cfg.source.active_profile.clone(),
        ToString::to_string,
    );

    let initial_rect = cfg.profiles.get(&profile_name).map_or_else(
        || {
            cfg.active_profile().map_or(
                pip_xray_core::NormalizedRect {
                    x: 0.515,
                    y: 0.470,
                    width: 0.485,
                    height: 0.475,
                },
                |p| p.rect,
            )
        },
        |p| p.rect,
    );

    if let Some(calibrated) = calibrate::run_calibrator(&cfg, initial_rect)? {
        cfg.profiles.insert(
            profile_name.clone(),
            OcclusionProfile {
                description: format!("Calibrated profile '{profile_name}'"),
                rect: calibrated,
            },
        );
        cfg.source.active_profile.clone_from(&profile_name);
        save_config(cfg_path, &cfg)?;
        println!(
            "Saved calibrated profile '{}' -> x={:.4}, y={:.4}, w={:.4}, h={:.4} ({})",
            profile_name,
            calibrated.x,
            calibrated.y,
            calibrated.width,
            calibrated.height,
            cfg_path.display()
        );
    } else {
        println!("Calibration cancelled; config unchanged.");
    }
    Ok(())
}

fn cmd_bench(args: &BenchArgs) -> Result<CmdOutcome, String> {
    let (slo_pass, output) = bench::run_bench(args)?;
    println!("{output}");
    Ok(if slo_pass {
        CmdOutcome::Ok
    } else {
        CmdOutcome::SloFailed
    })
}

async fn cmd_doctor(cfg_path: &std::path::Path, json: bool) -> Result<CmdOutcome, String> {
    let (ok, output) = doctor::run_doctor(cfg_path, json).await?;
    println!("{output}");
    if ok {
        Ok(CmdOutcome::Ok)
    } else {
        Err("doctor detected failing required prerequisites".into())
    }
}

async fn cmd_ctl(action: CtlAction) -> Result<CmdOutcome, String> {
    match action {
        CtlAction::Probe {
            samples,
            interval_ms,
            json,
            exercise,
            max_e2e_ms,
            max_cmp_ms,
            min_fps,
        } => {
            let (slo_pass, output) = probe::run_probe(&ProbeArgs {
                samples,
                interval_ms,
                json,
                exercise,
                max_e2e_ms,
                max_cmp_ms,
                min_fps,
            })
            .await?;
            println!("{output}");
            return Ok(if slo_pass {
                CmdOutcome::Ok
            } else {
                CmdOutcome::SloFailed
            });
        }
        CtlAction::Quit { if_running } => {
            let resp = quit_daemon(if_running).await?;
            println!("{resp}");
            return Ok(CmdOutcome::Ok);
        }
        CtlAction::Status => println!("{}", send_ctl_call("Status", None).await?),
        CtlAction::Mode { target } => {
            println!("{}", send_ctl_call("SetMode", Some(&target)).await?);
        }
        CtlAction::TogglePin => println!("{}", send_ctl_call("TogglePin", None).await?),
        CtlAction::Slot { target } => {
            println!("{}", send_ctl_call("SetSlot", Some(&target)).await?);
        }
        CtlAction::Anchor { target } => {
            println!("{}", send_ctl_call("SetAnchor", Some(&target)).await?);
        }
        CtlAction::Profile { target } => {
            println!("{}", send_ctl_call("SetProfile", Some(&target)).await?);
        }
        CtlAction::Hud { target } => {
            println!("{}", send_ctl_call("SetHud", Some(&target)).await?);
        }
    }
    Ok(CmdOutcome::Ok)
}

fn warn_if_stream_mismatch(cfg: &pip_xray_core::Config, stream_size: Option<(u32, u32)>) {
    if let Some((sw, sh)) = stream_size {
        let log_w = cfg.source.logical_width.max(1) as u32;
        let log_h = cfg.source.logical_height.max(1) as u32;
        let phys_w = (f64::from(log_w) * cfg.source.scale).round() as u32;
        let phys_h = (f64::from(log_h) * cfg.source.scale).round() as u32;
        let matches_logical = sw.abs_diff(log_w) <= 4 && sh.abs_diff(log_h) <= 4;
        let matches_physical = sw.abs_diff(phys_w) <= 4 && sh.abs_diff(phys_h) <= 4;
        if !matches_logical && !matches_physical {
            warn!(
                portal_stream = format!("{sw}x{sh}"),
                configured_source = %cfg.source.output,
                expected_logical = format!("{log_w}x{log_h}"),
                expected_physical = format!("{phys_w}x{phys_h}"),
                "Portal stream dimensions do NOT match configured PIP source! Re-run with `pip-xray run --reset-token` and pick the PIP monitor ({}).",
                cfg.source.output
            );
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn cmd_run(
    rt: &tokio::runtime::Runtime,
    cfg_path: &std::path::Path,
    mode_override: Option<&str>,
    slot_override: Option<&str>,
    profile_override: Option<&str>,
    reset_token: bool,
    no_hud: bool,
    replace: bool,
) -> Result<(), String> {
    let mut cfg = load_config(cfg_path)?;
    if no_hud {
        cfg.behavior.debug_hud = false;
    }
    if let Some(m) = mode_override {
        cfg.behavior.default_mode = m.parse::<RevealMode>().map_err(|e| e.to_string())?;
    }
    if let Some(s) = slot_override {
        cfg.select_slot(s).map_err(|e| e.to_string())?;
    }
    if let Some(p) = profile_override {
        cfg.select_profile(p).map_err(|e| e.to_string())?;
    }

    if replace {
        rt.block_on(replace_existing_daemon())?;
    }

    let profile = cfg.active_profile().map_err(|e| e.to_string())?.clone();
    let slot = cfg.active_slot().map_err(|e| e.to_string())?.clone();
    let zone = CursorZone {
        rect: profile.rect.to_logical_rect(&cfg.source.as_logical_output()),
        hysteresis_px: cfg.behavior.hysteresis_px,
    };

    let (cursor_tx, cursor_rx) = mpsc::channel();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let status = Arc::new(Mutex::new(DaemonStatus {
        pid: std::process::id(),
        mode: cfg.behavior.default_mode.to_string(),
        active_slot: slot.name.clone(),
        active_anchor: slot.anchor.as_str().to_string(),
        target_output: slot.output.clone(),
        active_profile: cfg.source.active_profile.clone(),
        source_output: cfg.source.output.clone(),
        cursor_in_zone: false,
        opacity: 0.0,
        debug_hud: cfg.behavior.debug_hud,
        perf: pip_xray_core::PerfMetrics::default(),
    }));

    // 1. Register D-Bus control & KWin callback service + open Portal ScreenCast
    let saved_token = if reset_token {
        None
    } else {
        load_portal_state().restore_token
    };

    let mailbox = Arc::new(FrameMailbox::new());
    let (_dbus_conn, screencast) = rt.block_on(async {
        let ipc_obj = PipXrayIpc::new(cursor_tx, cmd_tx, Arc::clone(&status), Arc::clone(&mailbox));
        let conn = ConnectionBuilder::session()
            .map_err(|e| format!("D-Bus session builder error: {e}"))?
            .name(DBUS_SERVICE)
            .map_err(|e| format!("failed to claim D-Bus name '{DBUS_SERVICE}' (is another pip-xray running?): {e}"))?
            .serve_at(DBUS_PATH, ipc_obj)
            .map_err(|e| format!("failed to register D-Bus object at '{DBUS_PATH}': {e}"))?
            .build()
            .await
            .map_err(|e| format!("D-Bus connection failed: {e}"))?;

        info!(service = DBUS_SERVICE, path = DBUS_PATH, "Session D-Bus control plane active");
        let sc = open_screencast(&conn, saved_token.as_deref()).await?;
        Ok::<_, String>((conn, sc))
    })?;

    warn_if_stream_mismatch(&cfg, screencast.stream_size);

    if let Some(tok) = &screencast.restore_token {
        if let Err(e) = save_portal_state(&PortalState {
            restore_token: Some(tok.clone()),
        }) {
            warn!("Failed to persist ScreenCast restore_token: {e}");
        }
    }

    // 2. Start direct zero-scaler PipeWire BGRA capture pipeline (GPU scales via wp_viewporter)
    let capture = CapturePipeline::start(
        screencast.pipewire_fd,
        screencast.node_id,
        profile.rect,
        cfg.behavior.max_fps,
        Arc::clone(&mailbox),
    )?;

    // 3. Start pluggable CursorTracker backend (KWin primary, Hyprland fallback)
    let mut tracker: Box<dyn CursorTracker> =
        match KWinScriptTracker::start(DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE, zone, cursor_rx) {
            Ok(t) => Box::new(t),
            Err(kwin_err) => {
                if let Some(hypr) = HyprlandTracker::detect(zone) {
                    info!("KWin unavailable ({kwin_err}); using Hyprland IPC cursor tracker");
                    Box::new(hypr)
                } else {
                    return Err(format!(
                        "No supported Wayland cursor tracker available (KWin failed: {kwin_err})"
                    ));
                }
            }
        };

    // 4. Hook SIGINT/SIGTERM for clean KWin script unload & GStreamer shutdown
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_sig = Arc::clone(&shutdown);
    let mailbox_sig = Arc::clone(&mailbox);
    rt.spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        info!("SIGINT received; shutting down pip-xray cleanly...");
        shutdown_sig.store(true, Ordering::Relaxed);
        mailbox_sig.notify_event();
    });

    // 5. Run native Wayland Layer-Shell renderer loop
    wayland::run_overlay_loop(
        cfg,
        &capture,
        &mailbox,
        &mut *tracker,
        &cmd_rx,
        &status,
        &shutdown,
    )
}
