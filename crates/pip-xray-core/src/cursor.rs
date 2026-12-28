// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Pluggable cursor-tracking contracts, zone hysteresis logic, hermetic mock tracker,
//! and KDE Plasma 6 KWin Scripting JS generator.

use std::collections::VecDeque;

use crate::error::CoreError;
use crate::geometry::LogicalRect;

/// Events delivered by a [`CursorTracker`] backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorEvent {
    /// Cursor entered the occluded PIP rectangle.
    EnteredZone,
    /// Cursor exited the occluded PIP rectangle (past hysteresis margin).
    ExitedZone,
}

/// Active occlusion bounding box with exit hysteresis margin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorZone {
    /// Exact occluded PIP rectangle in global desktop logical coordinates.
    pub rect: LogicalRect,
    /// Outward padding in logical pixels required before firing `ExitedZone`.
    pub hysteresis_px: i32,
}

impl CursorZone {
    /// Evaluates enter/exit state transition for logical point `(px, py)` given current `in_zone`.
    #[must_use]
    pub const fn evaluate(self, px: i32, py: i32, currently_in_zone: bool) -> bool {
        if currently_in_zone {
            self.rect.expanded(self.hysteresis_px).contains(px, py)
        } else {
            self.rect.contains(px, py)
        }
    }
}

/// Pluggable compositor cursor-tracker interface (KWin, Hyprland, or mock).
pub trait CursorTracker {
    /// Updates the watched logical bounding box dynamically (e.g., on profile change).
    fn update_zone(&mut self, zone: CursorZone) -> Result<(), CoreError>;

    /// Non-blocking poll for the next transition event.
    fn try_recv(&mut self) -> Option<CursorEvent>;
}

/// In-memory hermetic [`CursorTracker`] for deterministic sub-second unit tests.
#[derive(Debug, Default)]
pub struct MockCursorTracker {
    zone: Option<CursorZone>,
    in_zone: bool,
    queue: VecDeque<CursorEvent>,
}

impl MockCursorTracker {
    /// Creates a mock tracker initialized with `zone`.
    #[must_use]
    pub fn new(zone: CursorZone) -> Self {
        Self {
            zone: Some(zone),
            in_zone: false,
            queue: VecDeque::new(),
        }
    }

    /// Simulates moving the global cursor to logical coordinates `(x, y)`.
    pub fn move_to(&mut self, x: i32, y: i32) {
        if let Some(zone) = self.zone {
            let next = zone.evaluate(x, y, self.in_zone);
            if next != self.in_zone {
                self.in_zone = next;
                self.queue.push_back(if next {
                    CursorEvent::EnteredZone
                } else {
                    CursorEvent::ExitedZone
                });
            }
        }
    }

    /// Returns the currently configured zone.
    #[must_use]
    pub const fn zone(&self) -> Option<CursorZone> {
        self.zone
    }
}

impl CursorTracker for MockCursorTracker {
    fn update_zone(&mut self, zone: CursorZone) -> Result<(), CoreError> {
        self.zone = Some(zone);
        Ok(())
    }

    fn try_recv(&mut self) -> Option<CursorEvent> {
        self.queue.pop_front()
    }
}

/// Generates a minimal, zero-polling KDE Plasma 6 KWin JavaScript snippet.
///
/// The bounding-box and hysteresis checks run directly inside KWin's `cursorPosChanged`
/// callback, so **zero D-Bus traffic** is emitted during normal desktop use—only a single
/// `SetInZone(bool)` call when crossing into or out of the occluded PIP rectangle.
#[must_use]
pub fn render_kwin_tracker_script(
    dbus_service: &str,
    dbus_path: &str,
    dbus_interface: &str,
    zone: CursorZone,
) -> String {
    let r = zone.rect;
    let exp = zone.rect.expanded(zone.hysteresis_px);
    format!(
        r#"// Auto-generated transient KWin 6 cursor-zone tracker for pip-xray
(function() {{
    var inZone = false;
    var rx0 = {rx0}, ry0 = {ry0}, rx1 = {rx1}, ry1 = {ry1};
    var ex0 = {ex0}, ey0 = {ey0}, ex1 = {ex1}, ey1 = {ey1};

    function checkCursor() {{
        var p = workspace.cursorPos;
        var next;
        if (inZone) {{
            next = (p.x >= ex0 && p.x < ex1 && p.y >= ey0 && p.y < ey1);
        }} else {{
            next = (p.x >= rx0 && p.x < rx1 && p.y >= ry0 && p.y < ry1);
        }}
        if (next !== inZone) {{
            inZone = next;
            callDBus("{service}", "{path}", "{iface}", "SetInZone", inZone);
        }}
    }}

    if (workspace.cursorPosChanged) {{
        workspace.cursorPosChanged.connect(checkCursor);
    }}
    checkCursor();
}})();
"#,
        rx0 = r.x,
        ry0 = r.y,
        rx1 = r.right(),
        ry1 = r.bottom(),
        ex0 = exp.x,
        ey0 = exp.y,
        ex1 = exp.right(),
        ey1 = exp.bottom(),
        service = dbus_service,
        path = dbus_path,
        iface = dbus_interface,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_tracker_enforces_enter_and_exit_hysteresis() {
        let zone = CursorZone {
            rect: LogicalRect {
                x: 2000,
                y: 360,
                width: 1000,
                height: 360,
            },
            hysteresis_px: 15,
        };
        let mut tracker = MockCursorTracker::new(zone);

        // Outside -> no event
        tracker.move_to(1995, 400);
        assert_eq!(tracker.try_recv(), None);

        // Enter inside rect -> EnteredZone
        tracker.move_to(2010, 400);
        assert_eq!(tracker.try_recv(), Some(CursorEvent::EnteredZone));

        // Slightly outside rect (within 15px hysteresis) -> stays in zone
        tracker.move_to(1990, 400);
        assert_eq!(tracker.try_recv(), None);

        // Clearly outside hysteresis -> ExitedZone
        tracker.move_to(1980, 400);
        assert_eq!(tracker.try_recv(), Some(CursorEvent::ExitedZone));
    }

    #[test]
    fn kwin_script_embeds_exact_bounds_and_dbus_target() {
        let zone = CursorZone {
            rect: LogicalRect {
                x: 2166,
                y: 338,
                width: 834,
                height: 342,
            },
            hysteresis_px: 12,
        };
        let js = render_kwin_tracker_script(
            "org.kuasha.PipXray",
            "/PipXray",
            "org.kuasha.PipXray",
            zone,
        );
        assert!(js.contains("var rx0 = 2166, ry0 = 338, rx1 = 3000, ry1 = 680;"));
        assert!(js.contains("var ex0 = 2154, ey0 = 326, ex1 = 3012, ey1 = 692;"));
        assert!(js.contains(r#"callDBus("org.kuasha.PipXray", "/PipXray", "org.kuasha.PipXray", "SetInZone", inZone);"#));
    }
}
