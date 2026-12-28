// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Typed error definitions for `pip-xray-core`.

use thiserror::Error;

/// Domain errors raised during configuration validation, geometry math, or tracking.
#[derive(Debug, Error, PartialEq)]
pub enum CoreError {
    /// A normalized rectangle fell outside `[0.0, 1.0]` or had non-positive area.
    #[error("invalid normalized rect (x={x}, y={y}, w={width}, h={height})")]
    InvalidNormalizedRect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },

    /// Referenced occlusion profile name was not found in configuration.
    #[error("unknown occlusion profile: '{0}'")]
    UnknownProfile(String),

    /// Referenced projection slot name was not found in configuration.
    #[error("unknown projection slot: '{0}'")]
    UnknownSlot(String),

    /// Configuration must declare at least one projection slot and profile.
    #[error("configuration invalid: {0}")]
    InvalidConfig(String),

    /// Failed to parse TOML configuration text.
    #[error("failed to parse TOML config: {0}")]
    TomlParse(String),

    /// Failed to serialize TOML configuration text.
    #[error("failed to serialize TOML config: {0}")]
    TomlSerialize(String),

    /// Failed to parse a reveal mode string.
    #[error("unknown reveal mode '{0}' (expected: peek, xray, pin)")]
    UnknownRevealMode(String),

    /// Cursor tracker backend error.
    #[error("cursor tracker error: {0}")]
    Tracker(String),
}
