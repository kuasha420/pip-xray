// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Runtime environment & dependency diagnostics (`pip-xray doctor`).

use std::path::{Path, PathBuf};

use gstreamer as gst;
use serde::Serialize;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection as WlConnection, Dispatch, QueueHandle};
use zbus::{Connection, Proxy};

use crate::ipc::{dbus_name_has_owner, send_ctl_call, DBUS_SERVICE};
use crate::paths::{load_config, load_portal_state, portal_state_path};

/// Single diagnostic check result.
#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: &'static str,
    pub required: bool,
    pub detail: String,
}

/// JSON report emitted by `pip-xray doctor --json`.
#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

struct RegistryProbe;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for RegistryProbe {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Executes all diagnostic checks and returns `(all_required_ok, formatted_output)`.
pub async fn run_doctor(cfg_path: &Path, json: bool) -> Result<(bool, String), String> {
    let mut checks = Vec::new();
    checks.push(check_config(cfg_path));
    checks.push(check_portal_token());
    checks.extend(check_wayland());
    checks.push(check_gstreamer_pipewiresrc());
    checks.push(check_screencast_portal().await);
    checks.push(check_cursor_tracker().await);
    checks.push(check_live_daemon().await);

    let ok = checks
        .iter()
        .filter(|c| c.required)
        .all(|c| c.status == "ok");
    let report = DoctorReport { ok, checks };

    if json {
        let s = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize doctor report: {e}"))?;
        Ok((ok, s))
    } else {
        let mut lines = Vec::with_capacity(report.checks.len() + 1);
        for c in &report.checks {
            let tag = match c.status {
                "ok" => "OK  ",
                "warn" => "WARN",
                "info" => "INFO",
                _ => "FAIL",
            };
            lines.push(format!("[{tag}] {:<24} {}", c.name, c.detail));
        }
        lines.push(if ok {
            "Result: all required prerequisites passed.".into()
        } else {
            "Result: one or more required prerequisites failed.".into()
        });
        Ok((ok, lines.join("\n")))
    }
}

fn check_config(cfg_path: &Path) -> DoctorCheck {
    if !cfg_path.exists() {
        return DoctorCheck {
            name: "config".into(),
            status: "warn",
            required: false,
            detail: format!(
                "{} not found (defaults will be used; run `pip-xray init-config`)",
                cfg_path.display()
            ),
        };
    }
    match load_config(cfg_path) {
        Ok(cfg) => DoctorCheck {
            name: "config".into(),
            status: "ok",
            required: true,
            detail: format!(
                "{} valid (source={}, profile={}, slot={}, hud={}, idle_peek_fps={})",
                cfg_path.display(),
                cfg.source.output,
                cfg.source.active_profile,
                cfg.active_slot,
                cfg.behavior.debug_hud,
                cfg.behavior.idle_peek_fps
            ),
        },
        Err(e) => DoctorCheck {
            name: "config".into(),
            status: "fail",
            required: true,
            detail: e,
        },
    }
}

fn check_portal_token() -> DoctorCheck {
    let path = portal_state_path();
    let state = load_portal_state();
    match state.restore_token {
        Some(tok) if !tok.is_empty() => DoctorCheck {
            name: "portal_restore_token".into(),
            status: "ok",
            required: false,
            detail: format!("present in {}", path.display()),
        },
        _ => DoctorCheck {
            name: "portal_restore_token".into(),
            status: "warn",
            required: false,
            detail: format!(
                "missing in {} (first `pip-xray run` will prompt the portal picker)",
                path.display()
            ),
        },
    }
}

fn wayland_fail_checks(session_detail: String, skip_reason: &str) -> Vec<DoctorCheck> {
    vec![
        DoctorCheck {
            name: "wayland_session".into(),
            status: "fail",
            required: true,
            detail: session_detail,
        },
        DoctorCheck {
            name: "zwlr_layer_shell_v1".into(),
            status: "fail",
            required: true,
            detail: format!("skipped ({skip_reason})"),
        },
        DoctorCheck {
            name: "wp_viewporter".into(),
            status: "fail",
            required: true,
            detail: format!("skipped ({skip_reason})"),
        },
    ]
}

fn check_wayland() -> Vec<DoctorCheck> {
    let wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
    if wayland_display.is_empty() {
        return wayland_fail_checks("WAYLAND_DISPLAY is not set".into(), "no Wayland session");
    }

    let Ok(conn) = WlConnection::connect_to_env() else {
        return wayland_fail_checks(
            format!("failed to connect to WAYLAND_DISPLAY={wayland_display}"),
            "connection failed",
        );
    };

    let Ok((globals, _queue)) = registry_queue_init::<RegistryProbe>(&conn) else {
        return wayland_fail_checks(
            format!("connected to {wayland_display} but registry init failed"),
            "registry init failed",
        );
    };

    let mut has_layer_shell = false;
    let mut has_viewporter = false;
    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == "zwlr_layer_shell_v1" {
                has_layer_shell = true;
            } else if g.interface == "wp_viewporter" {
                has_viewporter = true;
            }
        }
    });

    vec![
        DoctorCheck {
            name: "wayland_session".into(),
            status: "ok",
            required: true,
            detail: format!("connected to WAYLAND_DISPLAY={wayland_display}"),
        },
        DoctorCheck {
            name: "zwlr_layer_shell_v1".into(),
            status: if has_layer_shell { "ok" } else { "fail" },
            required: true,
            detail: if has_layer_shell {
                "advertised by compositor".into()
            } else {
                "not advertised by compositor".into()
            },
        },
        DoctorCheck {
            name: "wp_viewporter".into(),
            status: if has_viewporter { "ok" } else { "fail" },
            required: true,
            detail: if has_viewporter {
                "advertised by compositor (GPU scaling enabled)".into()
            } else {
                "not advertised by compositor".into()
            },
        },
    ]
}

fn check_gstreamer_pipewiresrc() -> DoctorCheck {
    if let Err(e) = gst::init() {
        return DoctorCheck {
            name: "gstreamer_pipewiresrc".into(),
            status: "fail",
            required: true,
            detail: format!("gstreamer init failed: {e}"),
        };
    }
    if gst::ElementFactory::find("pipewiresrc").is_some() {
        DoctorCheck {
            name: "gstreamer_pipewiresrc".into(),
            status: "ok",
            required: true,
            detail: "pipewiresrc factory available".into(),
        }
    } else {
        DoctorCheck {
            name: "gstreamer_pipewiresrc".into(),
            status: "fail",
            required: true,
            detail: "pipewiresrc factory missing (install pipewire-gst / gst-plugin-pipewire)"
                .into(),
        }
    }
}

async fn check_screencast_portal() -> DoctorCheck {
    let Ok(conn) = Connection::session().await else {
        return DoctorCheck {
            name: "screencast_portal".into(),
            status: "fail",
            required: true,
            detail: "session D-Bus unreachable".into(),
        };
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Properties",
    )
    .await
    else {
        return DoctorCheck {
            name: "screencast_portal".into(),
            status: "fail",
            required: true,
            detail: "failed to construct portal Properties proxy".into(),
        };
    };
    match proxy
        .call::<_, _, zbus::zvariant::OwnedValue>(
            "Get",
            &("org.freedesktop.portal.ScreenCast", "version"),
        )
        .await
    {
        Ok(val) => {
            let ver = u32::try_from(val).ok();
            let detail = ver.map_or_else(
                || "org.freedesktop.portal.ScreenCast reachable".into(),
                |v| format!("org.freedesktop.portal.ScreenCast v{v} reachable"),
            );
            DoctorCheck {
                name: "screencast_portal".into(),
                status: "ok",
                required: true,
                detail,
            }
        }
        Err(e) => DoctorCheck {
            name: "screencast_portal".into(),
            status: "fail",
            required: true,
            detail: format!("ScreenCast portal unreachable: {e}"),
        },
    }
}

async fn check_cursor_tracker() -> DoctorCheck {
    if let Ok(conn) = Connection::session().await {
        if let Ok(true) = dbus_name_has_owner(&conn, "org.kde.KWin").await {
            return DoctorCheck {
                name: "cursor_tracker".into(),
                status: "ok",
                required: true,
                detail: "org.kde.KWin D-Bus scripting reachable".into(),
            };
        }
    }
    if let (Ok(sig), Ok(runtime)) = (
        std::env::var("HYPRLAND_INSTANCE_SIGNATURE"),
        std::env::var("XDG_RUNTIME_DIR"),
    ) {
        let sock = PathBuf::from(runtime)
            .join("hypr")
            .join(sig)
            .join(".socket.sock");
        if sock.exists() {
            return DoctorCheck {
                name: "cursor_tracker".into(),
                status: "ok",
                required: true,
                detail: format!("Hyprland IPC socket reachable ({})", sock.display()),
            };
        }
    }
    DoctorCheck {
        name: "cursor_tracker".into(),
        status: "fail",
        required: true,
        detail: "neither org.kde.KWin nor Hyprland IPC socket is reachable".into(),
    }
}

async fn check_live_daemon() -> DoctorCheck {
    let Ok(conn) = Connection::session().await else {
        return DoctorCheck {
            name: "daemon_status".into(),
            status: "info",
            required: false,
            detail: "session D-Bus unreachable".into(),
        };
    };
    match dbus_name_has_owner(&conn, DBUS_SERVICE).await {
        Ok(true) => match send_ctl_call("Status", None).await {
            Ok(raw) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let pid = v
                        .get("pid")
                        .and_then(serde_json::Value::as_u64)
                        .map_or_else(|| "unknown".into(), |p| p.to_string());
                    let mode = v
                        .get("mode")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?");
                    let slot = v
                        .get("active_slot")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("?");
                    DoctorCheck {
                        name: "daemon_status".into(),
                        status: "ok",
                        required: false,
                        detail: format!("running (pid={pid}, mode={mode}, slot={slot})"),
                    }
                } else {
                    DoctorCheck {
                        name: "daemon_status".into(),
                        status: "ok",
                        required: false,
                        detail: "running".into(),
                    }
                }
            }
            Err(e) => DoctorCheck {
                name: "daemon_status".into(),
                status: "warn",
                required: false,
                detail: format!("D-Bus name owned but Status call failed: {e}"),
            },
        },
        Ok(false) => DoctorCheck {
            name: "daemon_status".into(),
            status: "info",
            required: false,
            detail: format!("{DBUS_SERVICE} not running"),
        },
        Err(e) => DoctorCheck {
            name: "daemon_status".into(),
            status: "warn",
            required: false,
            detail: format!("failed to query {DBUS_SERVICE}: {e}"),
        },
    }
}
