// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Concrete [`CursorTracker`] backends (KDE Plasma 6 KWin Scripting D-Bus primary,
//! plus Hyprland IPC fallback).

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;

use pip_xray_core::{render_kwin_tracker_script, CoreError, CursorEvent, CursorTracker, CursorZone};
use tracing::{debug, info, warn};
use zbus::blocking::Connection as BlockingConnection;
use zbus::blocking::Proxy as BlockingProxy;

const KWIN_PLUGIN_NAME: &str = "pip-xray-cursor-tracker";

/// Event-driven KDE Plasma 6 KWin Scripting cursor tracker.
///
/// Installs a tiny transient JS script into KWin via `org.kde.kwin.Scripting` that
/// evaluates the occlusion bounding box inside KWin and emits a single D-Bus
/// `SetInZone(bool)` call only when crossing into or out of the PIP zone.
pub struct KWinScriptTracker {
    conn: BlockingConnection,
    dbus_service: String,
    dbus_path: String,
    dbus_interface: String,
    script_path: PathBuf,
    rx: mpsc::Receiver<CursorEvent>,
    loaded: bool,
}

impl KWinScriptTracker {
    /// Creates and loads a new transient KWin cursor-zone script.
    pub fn start(
        dbus_service: &str,
        dbus_path: &str,
        dbus_interface: &str,
        zone: CursorZone,
        rx: mpsc::Receiver<CursorEvent>,
    ) -> Result<Self, CoreError> {
        let conn = BlockingConnection::session()
            .map_err(|e| CoreError::Tracker(format!("D-Bus session connect failed: {e}")))?;

        let runtime_dir =
            std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let script_path = runtime_dir.join(format!("pip-xray-kwin-{}.js", std::process::id()));

        let mut tracker = Self {
            conn,
            dbus_service: dbus_service.to_string(),
            dbus_path: dbus_path.to_string(),
            dbus_interface: dbus_interface.to_string(),
            script_path,
            rx,
            loaded: false,
        };
        tracker.update_zone(zone)?;
        Ok(tracker)
    }

    fn kwin_proxy(&self) -> Result<BlockingProxy<'_>, CoreError> {
        BlockingProxy::new(
            &self.conn,
            "org.kde.KWin",
            "/Scripting",
            "org.kde.kwin.Scripting",
        )
        .map_err(|e| CoreError::Tracker(format!("KWin Scripting proxy error: {e}")))
    }

    fn unload_existing(&mut self) {
        if let Ok(proxy) = self.kwin_proxy() {
            let _: Result<bool, _> = proxy.call("unloadScript", &(KWIN_PLUGIN_NAME,));
        }
        self.loaded = false;
    }
}

impl CursorTracker for KWinScriptTracker {
    fn update_zone(&mut self, zone: CursorZone) -> Result<(), CoreError> {
        self.unload_existing();

        let js = render_kwin_tracker_script(
            &self.dbus_service,
            &self.dbus_path,
            &self.dbus_interface,
            zone,
        );
        fs::write(&self.script_path, js)
            .map_err(|e| CoreError::Tracker(format!("failed to write KWin script: {e}")))?;

        let proxy = self.kwin_proxy()?;
        let path_str = self.script_path.to_string_lossy().to_string();
        let script_id: i32 = proxy
            .call("loadScript", &(path_str.as_str(), KWIN_PLUGIN_NAME))
            .map_err(|e| CoreError::Tracker(format!("KWin loadScript failed: {e}")))?;
        if script_id < 0 {
            return Err(CoreError::Tracker(format!(
                "KWin loadScript returned {script_id} for {path_str}"
            )));
        }
        let _: () = proxy
            .call("start", &())
            .map_err(|e| CoreError::Tracker(format!("KWin Scripting.start failed: {e}")))?;
        drop(proxy);
        self.loaded = true;
        info!(
            script_id,
            x = zone.rect.x,
            y = zone.rect.y,
            w = zone.rect.width,
            h = zone.rect.height,
            "KWin cursor-zone tracker active"
        );
        Ok(())
    }

    fn try_recv(&mut self) -> Option<CursorEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for KWinScriptTracker {
    fn drop(&mut self) {
        if self.loaded {
            debug!("Unloading transient KWin cursor-zone tracker");
            self.unload_existing();
        }
        if let Err(e) = fs::remove_file(&self.script_path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("failed to remove temporary KWin script: {e}");
            }
        }
    }
}

/// Optional Hyprland IPC cursor tracker (queries `$HYPRLAND_INSTANCE_SIGNATURE` socket).
pub struct HyprlandTracker {
    socket_path: PathBuf,
    zone: CursorZone,
    in_zone: bool,
}

impl HyprlandTracker {
    /// Detects whether a live Hyprland compositor session is active and connects to its socket.
    pub fn detect(zone: CursorZone) -> Option<Self> {
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
        let path = PathBuf::from(runtime)
            .join("hypr")
            .join(sig)
            .join(".socket.sock");
        if path.exists() {
            Some(Self {
                socket_path: path,
                zone,
                in_zone: false,
            })
        } else {
            None
        }
    }

    fn query_cursor(&self) -> Option<(i32, i32)> {
        let mut sock = UnixStream::connect(&self.socket_path).ok()?;
        sock.write_all(b"j/cursorpos").ok()?;
        let mut buf = String::new();
        sock.read_to_string(&mut buf).ok()?;
        let v: serde_json::Value = serde_json::from_str(&buf).ok()?;
        let x = v.get("x")?.as_i64()? as i32;
        let y = v.get("y")?.as_i64()? as i32;
        Some((x, y))
    }
}

impl CursorTracker for HyprlandTracker {
    fn update_zone(&mut self, zone: CursorZone) -> Result<(), CoreError> {
        self.zone = zone;
        Ok(())
    }

    fn try_recv(&mut self) -> Option<CursorEvent> {
        let (x, y) = self.query_cursor()?;
        let next = self.zone.evaluate(x, y, self.in_zone);
        if next != self.in_zone {
            self.in_zone = next;
            return Some(if next {
                CursorEvent::EnteredZone
            } else {
                CursorEvent::ExitedZone
            });
        }
        None
    }
}
