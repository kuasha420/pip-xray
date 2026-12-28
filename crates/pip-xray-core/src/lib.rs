// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Pure core engine for `pip-xray`: resolution-independent PIP occlusion geometry,
//! TOML configuration, mouse-reactive reveal state machine, pluggable cursor tracker
//! contracts, and zero-dependency ARGB8888 Wayland SHM compositing.

pub mod composite;
pub mod config;
pub mod cursor;
pub mod error;
pub mod geometry;
pub mod hud;
pub mod state;

pub use composite::copy_strided_crop_into;
pub use config::{BehaviorConfig, Config, OcclusionProfile, ProjectionSlot, SlotAnchor, SourceConfig};
pub use cursor::{
    render_kwin_tracker_script, CursorEvent, CursorTracker, CursorZone, MockCursorTracker,
};
pub use error::CoreError;
pub use geometry::{CropInsets, LogicalOutput, LogicalRect, NormalizedRect, PixelRect};
pub use hud::{
    draw_hud_bar, format_hud_line, PerfMetrics, PerfTracker, StatSummary, TelemetrySummary,
};
pub use state::{RevealMode, RevealSnapshot, RevealStateMachine};
