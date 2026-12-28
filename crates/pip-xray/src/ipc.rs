// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Session D-Bus control plane (`org.kuasha.PipXray` at `/PipXray`) shared by the KWin
//! cursor script (`SetInZone`) and `pip-xray ctl` hotkeys/CLI commands.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use pip_xray_core::{CursorEvent, PerfMetrics};
use zbus::{interface, Connection, Proxy};

use crate::capture::FrameMailbox;

pub const DBUS_SERVICE: &str = "org.kuasha.PipXray";
pub const DBUS_PATH: &str = "/PipXray";
pub const DBUS_INTERFACE: &str = "org.kuasha.PipXray";

/// Live control commands dispatched from D-Bus into the Wayland main loop.
#[derive(Debug, Clone)]
pub enum ControlCommand {
    SetMode(String),
    TogglePin,
    SetSlot(String),
    SetAnchor(String),
    SetProfile(String),
    SetHud(String),
    Quit,
}

/// Read-only status snapshot updated by the main loop for `pip-xray ctl status`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub mode: String,
    pub active_slot: String,
    #[serde(default)]
    pub active_anchor: String,
    pub target_output: String,
    pub active_profile: String,
    pub source_output: String,
    pub cursor_in_zone: bool,
    pub opacity: f32,
    pub debug_hud: bool,
    pub perf: PerfMetrics,
}

/// D-Bus interface object served on `org.kuasha.PipXray` (`/PipXray`).
pub struct PipXrayIpc {
    cursor_tx: mpsc::Sender<CursorEvent>,
    cmd_tx: mpsc::Sender<ControlCommand>,
    status: Arc<Mutex<DaemonStatus>>,
    mailbox: Arc<FrameMailbox>,
}

impl PipXrayIpc {
    #[must_use]
    pub fn new(
        cursor_tx: mpsc::Sender<CursorEvent>,
        cmd_tx: mpsc::Sender<ControlCommand>,
        status: Arc<Mutex<DaemonStatus>>,
        mailbox: Arc<FrameMailbox>,
    ) -> Self {
        Self {
            cursor_tx,
            cmd_tx,
            status,
            mailbox,
        }
    }
}

#[interface(name = "org.kuasha.PipXray")]
impl PipXrayIpc {
    /// Invoked directly by the transient KWin 6 script on PIP zone enter/exit.
    fn set_in_zone(&self, in_zone: bool) {
        let ev = if in_zone {
            CursorEvent::EnteredZone
        } else {
            CursorEvent::ExitedZone
        };
        let _ = self.cursor_tx.send(ev);
        self.mailbox.notify_event();
    }

    /// Returns live daemon state as formatted JSON.
    fn status(&self) -> String {
        self.status
            .lock()
            .ok()
            .and_then(|s| serde_json::to_string_pretty(&*s).ok())
            .unwrap_or_else(|| "{}".to_string())
    }

    /// Sets or cycles reveal mode (`peek`, `xray`, `pin`, `cycle`).
    fn set_mode(&self, target: &str) -> String {
        let _ = self.cmd_tx.send(ControlCommand::SetMode(target.to_string()));
        self.mailbox.notify_event();
        format!("mode -> {target}")
    }

    /// Toggles pinned 100% visibility.
    fn toggle_pin(&self) -> String {
        let _ = self.cmd_tx.send(ControlCommand::TogglePin);
        self.mailbox.notify_event();
        "toggle-pin queued".to_string()
    }

    /// Switches projection slot (`next`, `prev`, slot name, or output name).
    fn set_slot(&self, target: &str) -> String {
        let _ = self.cmd_tx.send(ControlCommand::SetSlot(target.to_string()));
        self.mailbox.notify_event();
        format!("slot -> {target}")
    }

    /// Snaps the active projection slot to a corner/edge anchor (`top-left`, `top-right`,
    /// `bottom-left`, `bottom-right`, `center`, aliases `tl`/`tr`/`bl`/`br`, or `cycle`).
    fn set_anchor(&self, target: &str) -> String {
        let _ = self
            .cmd_tx
            .send(ControlCommand::SetAnchor(target.to_string()));
        self.mailbox.notify_event();
        format!("anchor -> {target}")
    }

    /// Switches occlusion profile (`next` or profile name).
    fn set_profile(&self, target: &str) -> String {
        let _ = self
            .cmd_tx
            .send(ControlCommand::SetProfile(target.to_string()));
        self.mailbox.notify_event();
        format!("profile -> {target}")
    }

    /// Sets or toggles the debug telemetry HUD bar (`on`, `off`, `toggle`).
    fn set_hud(&self, target: &str) -> String {
        let _ = self.cmd_tx.send(ControlCommand::SetHud(target.to_string()));
        self.mailbox.notify_event();
        format!("hud -> {target}")
    }

    /// Gracefully stops the daemon.
    fn quit(&self) {
        let _ = self.cmd_tx.send(ControlCommand::Quit);
        self.mailbox.notify_event();
    }
}

/// Returns `true` when a `zbus::Error` indicates the target D-Bus service name is not owned.
fn is_service_missing_error(err: &zbus::Error) -> bool {
    if let zbus::Error::MethodError(name, _, _) = err {
        let s = name.as_str();
        return s == "org.freedesktop.DBus.Error.ServiceUnknown"
            || s == "org.freedesktop.DBus.Error.NameHasNoOwner";
    }
    false
}

/// Checks whether a given D-Bus service name currently has an owner on the session bus.
pub async fn dbus_name_has_owner(conn: &Connection, service_name: &str) -> Result<bool, String> {
    let dbus_proxy = Proxy::new(
        conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .map_err(|e| format!("failed to open org.freedesktop.DBus proxy: {e}"))?;
    dbus_proxy
        .call("NameHasOwner", &(service_name,))
        .await
        .map_err(|e| format!("NameHasOwner({service_name}) failed: {e}"))
}

/// If `org.kuasha.PipXray` is currently registered on session D-Bus, gracefully calls `Quit`
/// and polls (50 ms interval, up to 3 s) until the service name vanishes.
pub async fn replace_existing_daemon() -> Result<(), String> {
    let conn = Connection::session()
        .await
        .map_err(|e| format!("failed to connect to session D-Bus: {e}"))?;
    if !dbus_name_has_owner(&conn, DBUS_SERVICE).await? {
        return Ok(());
    }

    let proxy = Proxy::new(&conn, DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE)
        .await
        .map_err(|e| format!("failed to open pip-xray D-Bus proxy: {e}"))?;
    if let Err(e) = proxy.call::<_, _, ()>("Quit", &()).await {
        if is_service_missing_error(&e) {
            return Ok(());
        }
        return Err(format!(
            "failed to send Quit to existing {DBUS_SERVICE} daemon: {e}"
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !dbus_name_has_owner(&conn, DBUS_SERVICE).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    Err(format!(
        "timed out after 3s waiting for existing '{DBUS_SERVICE}' daemon to exit"
    ))
}

/// Calls `Quit` on the running daemon, or returns `Ok("pip-xray is not running")` when
/// `if_running` is true and no daemon currently owns `org.kuasha.PipXray`.
pub async fn quit_daemon(if_running: bool) -> Result<String, String> {
    let conn = Connection::session()
        .await
        .map_err(|e| format!("failed to connect to session D-Bus: {e}"))?;

    if if_running && !dbus_name_has_owner(&conn, DBUS_SERVICE).await? {
        return Ok("pip-xray is not running".into());
    }

    let proxy = Proxy::new(&conn, DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE)
        .await
        .map_err(|e| format!("failed to open pip-xray D-Bus proxy: {e}"))?;
    match proxy.call::<_, _, ()>("Quit", &()).await {
        Ok(()) => Ok("pip-xray daemon stopping".into()),
        Err(e) if if_running && is_service_missing_error(&e) => Ok("pip-xray is not running".into()),
        Err(e) => Err(format!("is pip-xray running? ({e})")),
    }
}

/// Calls a D-Bus method on the running `pip-xray` daemon for `pip-xray ctl`.
pub async fn send_ctl_call(method: &str, arg: Option<&str>) -> Result<String, String> {
    if method == "Quit" && arg.is_none() {
        return quit_daemon(false).await;
    }
    let conn = Connection::session()
        .await
        .map_err(|e| format!("failed to connect to session D-Bus: {e}"))?;
    let proxy = Proxy::new(&conn, DBUS_SERVICE, DBUS_PATH, DBUS_INTERFACE)
        .await
        .map_err(|e| format!("failed to open pip-xray D-Bus proxy: {e}"))?;

    match (method, arg) {
        (m, None) => proxy
            .call(m, &())
            .await
            .map_err(|e| format!("is pip-xray running? ({e})")),
        (m, Some(a)) => proxy
            .call(m, &(a,))
            .await
            .map_err(|e| format!("is pip-xray running? ({e})")),
    }
}
