// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Deterministic, monotonic-time mouse-reactive reveal state machine with exit grace
//! hysteresis and smooth cubic ease-out opacity interpolation.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::config::BehaviorConfig;
use crate::error::CoreError;

/// Operating visibility mode for the projected Magic Window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevealMode {
    /// Ghost Peek: ~15% translucent always-on-top preview while idle; 100% when mouse enters PIP.
    Peek,
    /// Hidden X-Ray: completely invisible (0%) while idle; 100% only while mouse is inside PIP.
    Xray,
    /// Pinned: locked at 100% opacity regardless of cursor position.
    Pin,
}

impl RevealMode {
    /// Cycles `Peek -> Xray -> Pin -> Peek`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Peek => Self::Xray,
            Self::Xray => Self::Pin,
            Self::Pin => Self::Peek,
        }
    }

    /// Canonical lowercase string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Peek => "peek",
            Self::Xray => "xray",
            Self::Pin => "pin",
        }
    }
}

impl fmt::Display for RevealMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RevealMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "peek" | "ghost" => Ok(Self::Peek),
            "xray" | "x-ray" | "hidden" => Ok(Self::Xray),
            "pin" | "pinned" | "always" => Ok(Self::Pin),
            other => Err(CoreError::UnknownRevealMode(other.to_string())),
        }
    }
}

/// Snapshot of visual reveal state at a single monotonic timestamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RevealSnapshot {
    pub mode: RevealMode,
    pub cursor_in_zone: bool,
    pub revealed: bool,
    pub opacity: f32,
    pub animating: bool,
    pub should_commit: bool,
}

/// Deterministic reveal & fade state machine.
///
/// Uses explicit millisecond timestamps (`u64`) rather than wall-clock globals so unit tests
/// run instantaneously and deterministically with zero `thread::sleep`.
#[derive(Debug, Clone)]
pub struct RevealStateMachine {
    mode: RevealMode,
    pre_pin_mode: RevealMode,
    idle_opacity: f32,
    active_opacity: f32,
    exit_grace_ms: u64,
    fade_duration_ms: u64,

    cursor_in_zone: bool,
    grace_deadline_ms: Option<u64>,

    from_opacity: f32,
    target_opacity: f32,
    transition_start_ms: u64,
    last_opacity: f32,
}

impl RevealStateMachine {
    /// Creates a new state machine initialized from [`BehaviorConfig`].
    #[must_use]
    pub fn new(cfg: &BehaviorConfig, now_ms: u64) -> Self {
        let initial_target = Self::compute_target(
            cfg.default_mode,
            false,
            cfg.idle_opacity,
            cfg.active_opacity,
        );
        let pre_pin_mode = match cfg.default_mode {
            RevealMode::Pin => RevealMode::Peek,
            other => other,
        };
        Self {
            mode: cfg.default_mode,
            pre_pin_mode,
            idle_opacity: cfg.idle_opacity.clamp(0.0, 1.0),
            active_opacity: cfg.active_opacity.clamp(0.0, 1.0),
            exit_grace_ms: cfg.exit_grace_ms,
            fade_duration_ms: cfg.fade_duration_ms,
            cursor_in_zone: false,
            grace_deadline_ms: None,
            from_opacity: initial_target,
            target_opacity: initial_target,
            transition_start_ms: now_ms,
            last_opacity: initial_target,
        }
    }

    #[must_use]
    fn compute_target(mode: RevealMode, revealed: bool, idle: f32, active: f32) -> f32 {
        match mode {
            RevealMode::Pin => active,
            RevealMode::Peek => {
                if revealed {
                    active
                } else {
                    idle
                }
            }
            RevealMode::Xray => {
                if revealed {
                    active
                } else {
                    0.0
                }
            }
        }
    }

    /// Returns the active [`RevealMode`].
    #[must_use]
    pub const fn mode(&self) -> RevealMode {
        self.mode
    }

    /// Returns `true` if the cursor is currently inside the occluded PIP zone.
    #[must_use]
    pub const fn cursor_in_zone(&self) -> bool {
        self.cursor_in_zone
    }

    /// Records that the cursor entered the occluded PIP zone.
    pub fn on_cursor_entered(&mut self, now_ms: u64) {
        self.cursor_in_zone = true;
        self.grace_deadline_ms = None;
        self.retarget(now_ms);
    }

    /// Records that the cursor exited the occluded PIP zone, starting the grace timer.
    pub fn on_cursor_exited(&mut self, now_ms: u64) {
        self.cursor_in_zone = false;
        if self.exit_grace_ms == 0 {
            self.grace_deadline_ms = None;
            self.retarget(now_ms);
        } else {
            self.grace_deadline_ms = Some(now_ms.saturating_add(self.exit_grace_ms));
        }
    }

    /// Switches directly to `mode`.
    pub fn set_mode(&mut self, mode: RevealMode, now_ms: u64) {
        if mode != RevealMode::Pin {
            self.pre_pin_mode = mode;
        }
        self.mode = mode;
        self.retarget(now_ms);
    }

    /// Cycles `Peek -> Xray -> Pin -> Peek`.
    pub fn cycle_mode(&mut self, now_ms: u64) -> RevealMode {
        let next = self.mode.next();
        self.set_mode(next, now_ms);
        next
    }

    /// Toggles `Pin` on/off, restoring the previous non-pinned mode (`Peek` or `Xray`).
    pub fn toggle_pin(&mut self, now_ms: u64) -> RevealMode {
        if self.mode == RevealMode::Pin {
            self.mode = self.pre_pin_mode;
        } else {
            self.pre_pin_mode = self.mode;
            self.mode = RevealMode::Pin;
        }
        self.retarget(now_ms);
        self.mode
    }

    /// Evaluates grace timers and returns the current interpolated visual state at `now_ms`.
    pub fn tick(&mut self, now_ms: u64) -> RevealSnapshot {
        if let Some(deadline) = self.grace_deadline_ms {
            if now_ms >= deadline {
                self.grace_deadline_ms = None;
                self.retarget(deadline);
            }
        }

        let opacity = self.interpolated_opacity(now_ms);
        self.last_opacity = opacity;
        let animating = (opacity - self.target_opacity).abs() > 0.002;
        let revealed = self.is_effectively_revealed(now_ms);
        let should_commit = opacity > 0.002 || animating;

        RevealSnapshot {
            mode: self.mode,
            cursor_in_zone: self.cursor_in_zone,
            revealed,
            opacity,
            animating,
            should_commit,
        }
    }

    fn is_effectively_revealed(&self, now_ms: u64) -> bool {
        if self.mode == RevealMode::Pin || self.cursor_in_zone {
            return true;
        }
        self.grace_deadline_ms.is_some_and(|d| now_ms < d)
    }

    fn retarget(&mut self, now_ms: u64) {
        let current = self.interpolated_opacity(now_ms);
        let revealed = self.is_effectively_revealed(now_ms);
        let desired =
            Self::compute_target(self.mode, revealed, self.idle_opacity, self.active_opacity);
        if (desired - self.target_opacity).abs() > 0.001 {
            self.from_opacity = current;
            self.target_opacity = desired;
            self.transition_start_ms = now_ms;
        }
    }

    fn interpolated_opacity(&self, now_ms: u64) -> f32 {
        if self.fade_duration_ms == 0 {
            return self.target_opacity;
        }
        let elapsed = now_ms.saturating_sub(self.transition_start_ms);
        if elapsed >= self.fade_duration_ms {
            return self.target_opacity;
        }
        let t = (elapsed as f32) / (self.fade_duration_ms as f32);
        // Smooth cubic ease-out: 1 - (1 - t)^3
        let eased = 1.0 - (1.0 - t).powi(3);
        (self.from_opacity + (self.target_opacity - self.from_opacity) * eased).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peek_mode_fades_up_on_entry_and_honors_exit_grace() {
        let cfg = BehaviorConfig {
            default_mode: RevealMode::Peek,
            idle_opacity: 0.15,
            active_opacity: 1.0,
            exit_grace_ms: 350,
            fade_duration_ms: 100,
            ..BehaviorConfig::default()
        };
        let mut sm = RevealStateMachine::new(&cfg, 0);

        let s0 = sm.tick(0);
        assert!((s0.opacity - 0.15).abs() < 1e-4);
        assert!(!s0.revealed);
        assert!(s0.should_commit);

        // Cursor enters PIP zone -> smoothly rises to 1.0
        sm.on_cursor_entered(1000);
        let mid = sm.tick(1050);
        assert!(mid.opacity > 0.5 && mid.opacity < 1.0);
        assert!(mid.animating);

        let full = sm.tick(1100);
        assert!((full.opacity - 1.0).abs() < 1e-4);
        assert!(!full.animating);

        // Cursor exits at 2000 -> grace keeps it at 1.0 until 2350
        sm.on_cursor_exited(2000);
        assert!((sm.tick(2200).opacity - 1.0).abs() < 1e-4);

        // Re-entry during grace cancels fade-down completely
        sm.on_cursor_entered(2300);
        assert!((sm.tick(2500).opacity - 1.0).abs() < 1e-4);

        // Real exit past grace fades back down to 0.15
        sm.on_cursor_exited(3000);
        let after_grace_mid = sm.tick(3400);
        assert!(after_grace_mid.opacity < 1.0 && after_grace_mid.opacity > 0.15);
        let settled = sm.tick(3500);
        assert!((settled.opacity - 0.15).abs() < 1e-4);
    }

    #[test]
    fn xray_mode_drops_commits_when_fully_hidden() {
        let cfg = BehaviorConfig {
            default_mode: RevealMode::Xray,
            exit_grace_ms: 0,
            fade_duration_ms: 100,
            ..BehaviorConfig::default()
        };
        let mut sm = RevealStateMachine::new(&cfg, 0);
        let idle = sm.tick(0);
        assert!((idle.opacity - 0.0).abs() < 1e-4);
        assert!(!idle.should_commit);

        sm.on_cursor_entered(500);
        assert!(sm.tick(520).should_commit);
        assert!((sm.tick(600).opacity - 1.0).abs() < 1e-4);

        sm.on_cursor_exited(700);
        assert!(sm.tick(750).should_commit);
        let hidden = sm.tick(850);
        assert!((hidden.opacity - 0.0).abs() < 1e-4);
        assert!(!hidden.should_commit);
    }

    #[test]
    fn toggle_pin_remembers_prior_mode() {
        let cfg = BehaviorConfig {
            default_mode: RevealMode::Xray,
            fade_duration_ms: 0,
            ..BehaviorConfig::default()
        };
        let mut sm = RevealStateMachine::new(&cfg, 0);
        assert_eq!(sm.toggle_pin(10), RevealMode::Pin);
        assert!((sm.tick(10).opacity - 1.0).abs() < 1e-4);
        assert_eq!(sm.toggle_pin(20), RevealMode::Xray);
        assert!((sm.tick(20).opacity - 0.0).abs() < 1e-4);
    }
}
