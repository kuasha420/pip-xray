// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Resolution-independent geometry math for PIP occlusion regions, GStreamer `videocrop`
//! insets, and global Wayland logical cursor bounding boxes.

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Occluded rectangle expressed as fractions of the source monitor (`[0.0, 1.0]`).
///
/// Storing normalized coordinates ensures calibration stays accurate across display
/// scale changes (e.g., 1x vs 2x HiDPI) and maps identically onto both logical KWin
/// cursor coordinates and physical PipeWire video frames.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    /// Left edge fraction in `[0.0, 1.0)`.
    pub x: f64,
    /// Top edge fraction in `[0.0, 1.0)`.
    pub y: f64,
    /// Width fraction in `(0.0, 1.0]`.
    pub width: f64,
    /// Height fraction in `(0.0, 1.0]`.
    pub height: f64,
}

impl NormalizedRect {
    /// Minimum edge fraction enforced during interactive resizing (~2% of screen).
    pub const MIN_SPAN: f64 = 0.02;

    /// Constructs and validates a normalized rectangle.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Result<Self, CoreError> {
        let rect = Self {
            x,
            y,
            width,
            height,
        };
        rect.validate()?;
        Ok(rect)
    }

    /// Validates that all fields are finite, positive-area, and fit inside `[0.0, 1.0]`.
    pub fn validate(&self) -> Result<(), CoreError> {
        let finite = self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite();
        let in_bounds = self.x >= 0.0
            && self.y >= 0.0
            && self.width > 0.0
            && self.height > 0.0
            && (self.x + self.width) <= 1.000_001
            && (self.y + self.height) <= 1.000_001;
        if finite && in_bounds {
            Ok(())
        } else {
            Err(CoreError::InvalidNormalizedRect {
                x: self.x,
                y: self.y,
                width: self.width,
                height: self.height,
            })
        }
    }

    /// Clamps coordinates into `[0.0, 1.0]` while preserving minimum span.
    #[must_use]
    pub fn clamped(self) -> Self {
        let w = self.width.clamp(Self::MIN_SPAN, 1.0);
        let h = self.height.clamp(Self::MIN_SPAN, 1.0);
        let x = self.x.clamp(0.0, (1.0 - w).max(0.0));
        let y = self.y.clamp(0.0, (1.0 - h).max(0.0));
        Self {
            x,
            y,
            width: w,
            height: h,
        }
    }

    /// Translates the rectangle by `(dx, dy)` in normalized coordinates, clamped to screen edges.
    #[must_use]
    pub fn nudge(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width,
            height: self.height,
        }
        .clamped()
    }

    /// Resizes the rectangle by `(dw, dh)` anchored at `(x, y)`, or pulls left/top if exceeding 1.0.
    #[must_use]
    pub fn resize(self, dw: f64, dh: f64) -> Self {
        let width = (self.width + dw).clamp(Self::MIN_SPAN, 1.0);
        let height = (self.height + dh).clamp(Self::MIN_SPAN, 1.0);
        Self {
            x: self.x.min(1.0 - width),
            y: self.y.min(1.0 - height),
            width,
            height,
        }
        .clamped()
    }

    /// Converts this normalized rect into physical pixel coordinates for a stream of `(stream_w, stream_h)`.
    #[must_use]
    pub fn to_pixel_rect(self, stream_w: u32, stream_h: u32) -> PixelRect {
        let r = self.clamped();
        let sw = f64::from(stream_w);
        let sh = f64::from(stream_h);
        let x = (r.x * sw).round() as i32;
        let y = (r.y * sh).round() as i32;
        let max_w = stream_w.saturating_sub(x.max(0) as u32).max(1);
        let max_h = stream_h.saturating_sub(y.max(0) as u32).max(1);
        let width = ((r.width * sw).round() as u32).clamp(1, max_w);
        let height = ((r.height * sh).round() as u32).clamp(1, max_h);
        PixelRect {
            x: x.max(0),
            y: y.max(0),
            width,
            height,
        }
    }

    /// Converts this normalized rect into GStreamer `videocrop` insets (`left`, `top`, `right`, `bottom`).
    #[must_use]
    pub fn to_crop_insets(self, stream_w: u32, stream_h: u32) -> CropInsets {
        let px = self.to_pixel_rect(stream_w, stream_h);
        let left = px.x;
        let top = px.y;
        let right = (stream_w as i32 - px.x - px.width as i32).max(0);
        let bottom = (stream_h as i32 - px.y - px.height as i32).max(0);
        CropInsets {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Projects this normalized rect into global desktop logical coordinates on `output`.
    #[must_use]
    pub fn to_logical_rect(self, output: &LogicalOutput) -> LogicalRect {
        let r = self.clamped();
        let ow = f64::from(output.width.max(1));
        let oh = f64::from(output.height.max(1));
        let x = output.x + (r.x * ow).round() as i32;
        let y = output.y + (r.y * oh).round() as i32;
        let width = ((r.width * ow).round() as i32).max(1);
        let height = ((r.height * oh).round() as i32).max(1);
        LogicalRect {
            x,
            y,
            width,
            height,
        }
    }
}

/// Physical pixel rectangle inside a captured video stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Edge crop pixel counts directly consumable by GStreamer's `videocrop` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl CropInsets {
    /// Returns the cropped output `(width, height)` given original `(stream_w, stream_h)`.
    #[must_use]
    pub fn output_size(self, stream_w: u32, stream_h: u32) -> (u32, u32) {
        let w = (stream_w as i32 - self.left - self.right).max(1) as u32;
        let h = (stream_h as i32 - self.top - self.bottom).max(1) as u32;
        (w, h)
    }
}

/// Logical desktop output geometry (matching KDE Plasma / KWin coordinate space).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogicalOutput {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
}

/// Axis-aligned rectangle in global desktop logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LogicalRect {
    /// Right boundary (inclusive-exclusive: `x + width`).
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// Bottom boundary (inclusive-exclusive: `y + height`).
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    /// Returns `true` if logical cursor point `(px, py)` lies inside this rectangle.
    #[must_use]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// Expands all four edges outward by `pad` logical pixels (used for exit hysteresis).
    #[must_use]
    pub const fn expanded(self, pad: i32) -> Self {
        let p = if pad < 0 { 0 } else { pad };
        Self {
            x: self.x - p,
            y: self.y - p,
            width: self.width + p * 2,
            height: self.height + p * 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_insets_match_xiaomi_g34wqi_bottom_right_pip() {
        // 3440x1440 physical stream, bottom-right PIP Large (~48.5% wide, ~47.5% tall)
        let norm = NormalizedRect::new(0.515, 0.470, 0.485, 0.475).unwrap();
        let insets = norm.to_crop_insets(3440, 1440);
        let (cw, ch) = insets.output_size(3440, 1440);
        assert_eq!(insets.left, 1772);
        assert_eq!(insets.top, 677);
        assert_eq!(insets.right, 0);
        assert_eq!(cw, 1668);
        assert_eq!(ch, 684);
        assert_eq!(insets.left + cw as i32 + insets.right, 3440);
        assert_eq!(insets.top + ch as i32 + insets.bottom, 1440);
    }

    #[test]
    fn logical_rect_maps_hidpi_top_monitor_accurately() {
        let top = LogicalOutput {
            name: "DP-1".into(),
            x: 1280,
            y: 0,
            width: 1720,
            height: 720,
            scale: 2.0,
        };
        let norm = NormalizedRect::new(0.50, 0.50, 0.50, 0.50).unwrap();
        let lr = norm.to_logical_rect(&top);
        assert_eq!(lr.x, 2140);
        assert_eq!(lr.y, 360);
        assert_eq!(lr.width, 860);
        assert_eq!(lr.height, 360);
        assert!(lr.contains(2140, 360));
        assert!(lr.contains(2999, 719));
        assert!(!lr.contains(2139, 360));
        assert!(!lr.contains(3000, 720));
    }

    #[test]
    fn nudge_and_resize_stay_clamped_within_unit_square() {
        let start = NormalizedRect::new(0.8, 0.8, 0.2, 0.2).unwrap();
        let nudged = start.nudge(0.5, 0.5);
        assert!((nudged.x - 0.8).abs() < 1e-9);
        assert!((nudged.y - 0.8).abs() < 1e-9);
        let shrunk = start.resize(-0.5, -0.5);
        assert!((shrunk.width - NormalizedRect::MIN_SPAN).abs() < 1e-9);
        assert!((shrunk.height - NormalizedRect::MIN_SPAN).abs() < 1e-9);
    }

    #[test]
    fn rejects_invalid_normalized_rects() {
        assert!(NormalizedRect::new(-0.1, 0.0, 0.5, 0.5).is_err());
        assert!(NormalizedRect::new(0.6, 0.0, 0.5, 0.5).is_err());
        assert!(NormalizedRect::new(0.0, 0.0, 0.0, 0.5).is_err());
        assert!(NormalizedRect::new(f64::NAN, 0.0, 0.5, 0.5).is_err());
    }
}
