// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! TOML configuration schema, built-in PIP presets, and multi-monitor slot switching.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::geometry::{LogicalOutput, NormalizedRect};
use crate::state::RevealMode;

/// Screen edge/corner anchor for Wayland `zwlr_layer_shell_v1` placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SlotAnchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

impl SlotAnchor {
    /// Returns the canonical kebab-case anchor name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
            Self::Center => "center",
        }
    }

    /// Advances clockwise through corners and center (`tl -> tr -> br -> bl -> center -> tl`).
    #[must_use]
    pub const fn cycle(self) -> Self {
        match self {
            Self::TopLeft => Self::TopRight,
            Self::TopRight => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
            Self::BottomLeft => Self::Center,
            Self::Center => Self::TopLeft,
        }
    }
}

impl fmt::Display for SlotAnchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SlotAnchor {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "top-left" | "tl" => Ok(Self::TopLeft),
            "top-right" | "tr" => Ok(Self::TopRight),
            "bottom-left" | "bl" => Ok(Self::BottomLeft),
            "bottom-right" | "br" => Ok(Self::BottomRight),
            "center" => Ok(Self::Center),
            other => Err(CoreError::InvalidConfig(format!(
                "unknown anchor '{other}' (expected top-left|top-right|bottom-left|bottom-right|center|cycle)"
            ))),
        }
    }
}

/// Named occlusion rectangle corresponding to a monitor's hardware PIP/PBP preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcclusionProfile {
    /// Human-readable description (e.g., `"Xiaomi G34WQi PIP Large (Bottom-Right)"`).
    pub description: String,
    /// Normalized occlusion rectangle on the source monitor.
    pub rect: NormalizedRect,
}

/// Source monitor configuration (the monitor displaying the hardware PIP overlay).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceConfig {
    /// Wayland connector name (e.g., `"DP-1"`).
    pub output: String,
    /// Global logical X origin in compositor coordinates.
    pub logical_x: i32,
    /// Global logical Y origin in compositor coordinates.
    pub logical_y: i32,
    /// Logical width in compositor coordinates (physical width / scale).
    pub logical_width: i32,
    /// Logical height in compositor coordinates (physical height / scale).
    pub logical_height: i32,
    /// Display scale factor (e.g., `2.0` for 200% HiDPI).
    pub scale: f64,
    /// Active occlusion profile key in `Config::profiles`.
    pub active_profile: String,
}

impl SourceConfig {
    /// Returns this source's geometry as a [`LogicalOutput`].
    #[must_use]
    pub fn as_logical_output(&self) -> LogicalOutput {
        LogicalOutput {
            name: self.output.clone(),
            x: self.logical_x,
            y: self.logical_y,
            width: self.logical_width,
            height: self.logical_height,
            scale: self.scale,
        }
    }
}

/// Target monitor projection slot where the Magic Window parks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectionSlot {
    /// Short slot identifier used by `pip-xray ctl slot <name>` (e.g., `"right"`, `"main"`, `"left"`).
    pub name: String,
    /// Wayland connector name (e.g., `"HDMI-A-1"`, `"DP-3"`, `"DP-2"`).
    pub output: String,
    /// Corner/edge anchor on the target monitor.
    pub anchor: SlotAnchor,
    /// Horizontal margin from anchored edge (logical pixels).
    pub margin_x: i32,
    /// Vertical margin from anchored edge (logical pixels).
    pub margin_y: i32,
    /// Rendered Magic Window width (logical pixels).
    pub width: u32,
    /// Rendered Magic Window height (logical pixels).
    pub height: u32,
}

/// Reveal animations, opacity levels, and cursor hysteresis settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorConfig {
    /// Startup reveal mode (`peek`, `xray`, or `pin`).
    pub default_mode: RevealMode,
    /// Opacity while idle in `peek` mode (`0.0..=1.0`, default `0.15`).
    pub idle_opacity: f32,
    /// Opacity when cursor is inside the occluded PIP zone or pinned (`0.0..=1.0`, default `1.0`).
    pub active_opacity: f32,
    /// Grace delay in milliseconds after cursor leaves PIP zone before fading back down.
    pub exit_grace_ms: u64,
    /// Smooth opacity fade transition duration in milliseconds.
    pub fade_duration_ms: u64,
    /// Outward exit hysteresis padding in logical pixels around the PIP rectangle.
    pub hysteresis_px: i32,
    /// Draw a subtle glowing status border around the projected window.
    pub border_glow: bool,
    /// Render a live performance/latency HUD strip directly above the Magic Window.
    #[serde(default = "default_debug_hud")]
    pub debug_hud: bool,
    /// Target capture framerate cap (0 = uncapped PipeWire stream rate).
    pub max_fps: u32,
    /// Capture framerate cap while Ghost Peek is idle outside the PIP zone (0 = full `max_fps`).
    #[serde(default = "default_idle_peek_fps")]
    pub idle_peek_fps: u32,
}

const fn default_debug_hud() -> bool {
    true
}

const fn default_idle_peek_fps() -> u32 {
    15
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            default_mode: RevealMode::Peek,
            idle_opacity: 0.16,
            active_opacity: 1.0,
            exit_grace_ms: 350,
            fade_duration_ms: 140,
            hysteresis_px: 12,
            border_glow: true,
            debug_hud: true,
            max_fps: 60,
            idle_peek_fps: 15,
        }
    }
}

/// Top-level `pip-xray` configuration persisted at `~/.config/pip-xray/config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub source: SourceConfig,
    pub active_slot: String,
    pub behavior: BehaviorConfig,
    pub profiles: BTreeMap<String, OcclusionProfile>,
    pub slots: Vec<ProjectionSlot>,
}

impl Default for Config {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "pip-large".to_string(),
            OcclusionProfile {
                description: "Hardware PIP Large (Bottom-Right, ~48% x 48%)".to_string(),
                rect: NormalizedRect {
                    x: 0.515,
                    y: 0.470,
                    width: 0.485,
                    height: 0.475,
                },
            },
        );
        profiles.insert(
            "pip-medium".to_string(),
            OcclusionProfile {
                description: "Hardware PIP Medium (Bottom-Right, ~36% x 36%)".to_string(),
                rect: NormalizedRect {
                    x: 0.635,
                    y: 0.585,
                    width: 0.365,
                    height: 0.365,
                },
            },
        );
        profiles.insert(
            "pip-small".to_string(),
            OcclusionProfile {
                description: "Hardware PIP Small (Bottom-Right, ~28% x 28%)".to_string(),
                rect: NormalizedRect {
                    x: 0.715,
                    y: 0.665,
                    width: 0.285,
                    height: 0.285,
                },
            },
        );
        profiles.insert(
            "pbp-right".to_string(),
            OcclusionProfile {
                description: "Hardware PBP 50/50 Right Half".to_string(),
                rect: NormalizedRect {
                    x: 0.500,
                    y: 0.000,
                    width: 0.500,
                    height: 1.000,
                },
            },
        );

        let slots = vec![
            ProjectionSlot {
                name: "right".to_string(),
                output: "HDMI-A-1".to_string(),
                anchor: SlotAnchor::BottomLeft,
                margin_x: 24,
                margin_y: 24,
                width: 820,
                height: 360,
            },
            ProjectionSlot {
                name: "main".to_string(),
                output: "DP-3".to_string(),
                anchor: SlotAnchor::TopRight,
                margin_x: 24,
                margin_y: 24,
                width: 740,
                height: 325,
            },
            ProjectionSlot {
                name: "left".to_string(),
                output: "DP-2".to_string(),
                anchor: SlotAnchor::BottomRight,
                margin_x: 24,
                margin_y: 24,
                width: 820,
                height: 360,
            },
        ];

        Self {
            source: SourceConfig {
                output: "DP-1".to_string(),
                logical_x: 1280,
                logical_y: 0,
                logical_width: 1720,
                logical_height: 720,
                scale: 2.0,
                active_profile: "pip-large".to_string(),
            },
            active_slot: "right".to_string(),
            behavior: BehaviorConfig::default(),
            profiles,
            slots,
        }
    }
}

impl Config {
    /// Parses and validates a TOML configuration string.
    pub fn from_toml(raw: &str) -> Result<Self, CoreError> {
        let cfg: Self = toml::from_str(raw).map_err(|e| CoreError::TomlParse(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serializes this configuration to formatted TOML.
    pub fn to_toml(&self) -> Result<String, CoreError> {
        toml::to_string_pretty(self).map_err(|e| CoreError::TomlSerialize(e.to_string()))
    }

    /// Validates all cross-references, rectangle bounds, and opacity invariants.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.source.output.trim().is_empty() {
            return Err(CoreError::InvalidConfig(
                "source.output cannot be empty".into(),
            ));
        }
        if self.source.logical_width <= 0 || self.source.logical_height <= 0 {
            return Err(CoreError::InvalidConfig(
                "source logical dimensions must be positive".into(),
            ));
        }
        if self.profiles.is_empty() {
            return Err(CoreError::InvalidConfig(
                "at least one occlusion profile is required".into(),
            ));
        }
        for profile in self.profiles.values() {
            profile.rect.validate()?;
        }
        if !self.profiles.contains_key(&self.source.active_profile) {
            return Err(CoreError::UnknownProfile(
                self.source.active_profile.clone(),
            ));
        }
        if self.slots.is_empty() {
            return Err(CoreError::InvalidConfig(
                "at least one projection slot is required".into(),
            ));
        }
        for slot in &self.slots {
            if slot.name.trim().is_empty() || slot.output.trim().is_empty() {
                return Err(CoreError::InvalidConfig(
                    "slot name and output must be non-empty".into(),
                ));
            }
            if slot.width == 0 || slot.height == 0 {
                return Err(CoreError::InvalidConfig(format!(
                    "slot '{}' width and height must be positive",
                    slot.name
                )));
            }
        }
        if !self.slots.iter().any(|s| s.name == self.active_slot) {
            return Err(CoreError::UnknownSlot(self.active_slot.clone()));
        }
        if !(0.0..=1.0).contains(&self.behavior.idle_opacity)
            || !(0.0..=1.0).contains(&self.behavior.active_opacity)
        {
            return Err(CoreError::InvalidConfig(
                "opacities must be in [0.0, 1.0]".into(),
            ));
        }
        Ok(())
    }

    /// Returns the currently active occlusion profile.
    pub fn active_profile(&self) -> Result<&OcclusionProfile, CoreError> {
        self.profiles
            .get(&self.source.active_profile)
            .ok_or_else(|| CoreError::UnknownProfile(self.source.active_profile.clone()))
    }

    /// Returns the currently active projection slot.
    pub fn active_slot(&self) -> Result<&ProjectionSlot, CoreError> {
        self.slots
            .iter()
            .find(|s| s.name == self.active_slot)
            .ok_or_else(|| CoreError::UnknownSlot(self.active_slot.clone()))
    }

    /// Advances `active_slot` to the next (or previous) configured slot and returns it.
    pub fn cycle_slot(&mut self, forward: bool) -> Result<&ProjectionSlot, CoreError> {
        let len = self.slots.len();
        if len == 0 {
            return Err(CoreError::InvalidConfig("no projection slots".into()));
        }
        let idx = self
            .slots
            .iter()
            .position(|s| s.name == self.active_slot)
            .unwrap_or(0);
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        self.active_slot.clone_from(&self.slots[next].name);
        Ok(&self.slots[next])
    }

    /// Switches `active_slot` by slot name or Wayland output name (e.g., `"main"` or `"DP-3"`).
    pub fn select_slot(&mut self, name_or_output: &str) -> Result<&ProjectionSlot, CoreError> {
        let idx = self
            .slots
            .iter()
            .position(|s| {
                s.name.eq_ignore_ascii_case(name_or_output)
                    || s.output.eq_ignore_ascii_case(name_or_output)
            })
            .ok_or_else(|| CoreError::UnknownSlot(name_or_output.to_string()))?;
        self.active_slot.clone_from(&self.slots[idx].name);
        Ok(&self.slots[idx])
    }

    /// Updates the active projection slot's corner/edge anchor (`cycle` or any valid anchor name).
    pub fn set_active_anchor(&mut self, target: &str) -> Result<&ProjectionSlot, CoreError> {
        let idx = self
            .slots
            .iter()
            .position(|s| s.name == self.active_slot)
            .ok_or_else(|| CoreError::UnknownSlot(self.active_slot.clone()))?;
        let next = if target.trim().eq_ignore_ascii_case("cycle") {
            self.slots[idx].anchor.cycle()
        } else {
            target.parse::<SlotAnchor>()?
        };
        self.slots[idx].anchor = next;
        Ok(&self.slots[idx])
    }

    /// Advances `source.active_profile` to the next alphabetical occlusion profile.
    pub fn cycle_profile(&mut self) -> Result<(&str, &OcclusionProfile), CoreError> {
        let keys: Vec<String> = self.profiles.keys().cloned().collect();
        if keys.is_empty() {
            return Err(CoreError::InvalidConfig("no occlusion profiles".into()));
        }
        let idx = keys
            .iter()
            .position(|k| k == &self.source.active_profile)
            .unwrap_or(0);
        let next_key = keys[(idx + 1) % keys.len()].clone();
        self.source.active_profile.clone_from(&next_key);
        let p = self
            .profiles
            .get(&self.source.active_profile)
            .ok_or(CoreError::UnknownProfile(next_key))?;
        Ok((self.source.active_profile.as_str(), p))
    }

    /// Selects a named occlusion profile.
    pub fn select_profile(&mut self, name: &str) -> Result<&OcclusionProfile, CoreError> {
        if !self.profiles.contains_key(name) {
            return Err(CoreError::UnknownProfile(name.to_string()));
        }
        self.source.active_profile = name.to_string();
        self.active_profile()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_through_toml() {
        let cfg = Config::default();
        cfg.validate().unwrap();
        let raw = cfg.to_toml().unwrap();
        let parsed = Config::from_toml(&raw).unwrap();
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn slot_cycling_and_selection_work_by_name_or_output() {
        let mut cfg = Config::default();
        assert_eq!(cfg.active_slot().unwrap().name, "right");
        assert_eq!(cfg.cycle_slot(true).unwrap().name, "main");
        assert_eq!(cfg.cycle_slot(true).unwrap().name, "left");
        assert_eq!(cfg.cycle_slot(true).unwrap().name, "right");
        assert_eq!(cfg.cycle_slot(false).unwrap().name, "left");
        assert_eq!(cfg.select_slot("DP-3").unwrap().name, "main");
        assert!(cfg.select_slot("NONEXISTENT").is_err());
    }

    #[test]
    fn profile_cycling_and_validation_enforce_invariants() {
        let mut cfg = Config::default();
        assert_eq!(cfg.source.active_profile, "pip-large");
        let (next_name, _) = cfg.cycle_profile().unwrap();
        assert_ne!(next_name, "pip-large");
        assert!(cfg.select_profile("missing").is_err());

        cfg.behavior.idle_opacity = 1.5;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn slot_anchor_parse_display_cycle_and_set_active() {
        assert_eq!("tl".parse::<SlotAnchor>().unwrap(), SlotAnchor::TopLeft);
        assert_eq!("TOP-RIGHT".parse::<SlotAnchor>().unwrap(), SlotAnchor::TopRight);
        assert_eq!("br".parse::<SlotAnchor>().unwrap(), SlotAnchor::BottomRight);
        assert_eq!("bl".parse::<SlotAnchor>().unwrap(), SlotAnchor::BottomLeft);
        assert_eq!("center".parse::<SlotAnchor>().unwrap(), SlotAnchor::Center);
        assert!("diagonal".parse::<SlotAnchor>().is_err());

        let mut a = SlotAnchor::TopLeft;
        let expected = [
            SlotAnchor::TopRight,
            SlotAnchor::BottomRight,
            SlotAnchor::BottomLeft,
            SlotAnchor::Center,
            SlotAnchor::TopLeft,
        ];
        for exp in expected {
            a = a.cycle();
            assert_eq!(a, exp);
            assert_eq!(a.to_string(), exp.as_str());
        }

        let mut cfg = Config::default();
        assert_eq!(cfg.set_active_anchor("top-right").unwrap().anchor, SlotAnchor::TopRight);
        assert_eq!(cfg.set_active_anchor("cycle").unwrap().anchor, SlotAnchor::BottomRight);
        assert!(cfg.set_active_anchor("bogus").is_err());
    }
}
