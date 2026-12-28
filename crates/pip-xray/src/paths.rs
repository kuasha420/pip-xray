// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Configuration, restore-token state paths, and optional `kscreen-doctor -j` auto-detection.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pip_xray_core::{Config, ProjectionSlot, SlotAnchor};
use serde::{Deserialize, Serialize};

/// Persisted XDG Portal ScreenCast session restore token.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PortalState {
    pub restore_token: Option<String>,
}

/// Resolves the active config path (`~/.config/pip-xray/config.toml` by default).
#[must_use]
pub fn default_config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pip-xray")
        .join("config.toml")
}

/// Resolves the persisted portal state path (`~/.local/state/pip-xray/portal_state.json`).
#[must_use]
pub fn portal_state_path() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pip-xray")
        .join("portal_state.json")
}

/// Loads `Config` from `path`, or falls back to `Config::default()` if the file does not exist.
pub fn load_config(path: &Path) -> Result<Config, String> {
    if !path.exists() {
        return Ok(Config::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read config '{}': {e}", path.display()))?;
    Config::from_toml(&raw).map_err(|e| format!("invalid config '{}': {e}", path.display()))
}

/// Persists `Config` to `path`, creating parent directories automatically.
pub fn save_config(path: &Path, cfg: &Config) -> Result<(), String> {
    cfg.validate().map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
    }
    let raw = cfg.to_toml().map_err(|e| e.to_string())?;
    fs::write(path, raw).map_err(|e| format!("failed to write '{}': {e}", path.display()))
}

/// Loads the persisted ScreenCast `restore_token` if present.
#[must_use]
pub fn load_portal_state() -> PortalState {
    let path = portal_state_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Persists the ScreenCast `restore_token` to disk.
pub fn save_portal_state(state: &PortalState) -> Result<(), String> {
    let path = portal_state_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let raw = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(path, raw).map_err(|e| e.to_string())
}

#[derive(Debug)]
struct DetectedOutput {
    name: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f64,
}

/// Attempts to build an auto-detected [`Config`] from live KDE `kscreen-doctor -j` geometry.
///
/// Falls back cleanly to [`Config::default()`] if `kscreen-doctor` is unavailable.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn detect_initial_config() -> Config {
    let mut cfg = Config::default();
    let Ok(out) = Command::new("kscreen-doctor").arg("-j").output() else {
        return cfg;
    };
    if !out.status.success() {
        return cfg;
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return cfg;
    };
    let Some(outputs) = json.get("outputs").and_then(|v| v.as_array()) else {
        return cfg;
    };

    let mut enabled: Vec<DetectedOutput> = Vec::new();
    for o in outputs {
        if !o.get("enabled").and_then(serde_json::Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(name) = o.get("name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let scale = o
            .get("scale")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0)
            .max(0.5);
        let x = o
            .pointer("/pos/x")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let y = o
            .pointer("/pos/y")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let phys_w = o
            .pointer("/size/width")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(1920) as f64;
        let phys_h = o
            .pointer("/size/height")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(1080) as f64;
        enabled.push(DetectedOutput {
            name: name.to_string(),
            x,
            y,
            w: (phys_w / scale).round() as i32,
            h: (phys_h / scale).round() as i32,
            scale,
        });
    }

    if enabled.is_empty() {
        return cfg;
    }

    // Prefer the top-most ultrawide (smallest y, widest aspect) as the default PIP source
    enabled.sort_by_key(|d| (d.y, -d.w));
    let src = &enabled[0];
    cfg.source.output.clone_from(&src.name);
    cfg.source.logical_x = src.x;
    cfg.source.logical_y = src.y;
    cfg.source.logical_width = src.w;
    cfg.source.logical_height = src.h;
    cfg.source.scale = src.scale;

    // Build target projection slots from all other enabled monitors (right-most first)
    let mut others: Vec<&DetectedOutput> = enabled.iter().skip(1).collect();
    others.sort_by_key(|d| -d.x);
    if !others.is_empty() {
        let mut slots = Vec::new();
        for (idx, o) in others.iter().enumerate() {
            let (slot_name, anchor) = if idx == 0 {
                ("right".to_string(), SlotAnchor::BottomLeft)
            } else if idx + 1 == others.len() && others.len() > 2 {
                ("left".to_string(), SlotAnchor::BottomRight)
            } else if o.w >= 1600 {
                ("main".to_string(), SlotAnchor::TopRight)
            } else {
                (format!("slot-{}", idx + 1), SlotAnchor::TopRight)
            };
            let w = (f64::from(o.w) * 0.62).round().clamp(420.0, 960.0) as u32;
            let h = ((f64::from(w)) * 0.44).round().clamp(200.0, 480.0) as u32;
            slots.push(ProjectionSlot {
                name: slot_name,
                output: o.name.clone(),
                anchor,
                margin_x: 24,
                margin_y: 24,
                width: w,
                height: h,
            });
        }
        cfg.active_slot.clone_from(&slots[0].name);
        cfg.slots = slots;
    }
    cfg
}
