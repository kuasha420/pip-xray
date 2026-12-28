// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Zero-dependency crisp monospace HUD strip renderer and O(1) bounded performance
//! telemetry tracker (FPS, frametime, capture/composite/end-to-end latencies).

use serde::{Deserialize, Serialize};

/// Bounded, O(1)-memory rolling performance metrics for the live debug HUD.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct PerfMetrics {
    /// Rolling PipeWire capture framerate (frames/sec).
    pub capture_fps: f32,
    /// Rolling Wayland render/commit framerate (frames/sec).
    pub render_fps: f32,
    /// Smoothed inter-frame frametime in milliseconds.
    pub frametime_ms: f32,
    /// Smoothed PipeWire row-crop copy duration in milliseconds.
    pub capture_ms: f32,
    /// Smoothed ARGB8888 compositing + HUD draw duration in milliseconds.
    pub composite_ms: f32,
    /// Smoothed end-to-end latency from PipeWire `appsink` arrival to `wl_surface.commit`.
    pub e2e_ms: f32,
    /// Cropped buffer width (physical source pixels).
    pub crop_width: u32,
    /// Cropped buffer height (physical source pixels).
    pub crop_height: u32,
}

/// Stateful EMA/window performance tracker driven by explicit microsecond timestamps.
#[derive(Debug, Clone)]
pub struct PerfTracker {
    metrics: PerfMetrics,
    cap_win_start_us: u64,
    cap_win_frames: u32,
    last_capture_us: Option<u64>,
    ren_win_start_us: u64,
    ren_win_frames: u32,
    last_render_us: Option<u64>,
}

impl Default for PerfTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl PerfTracker {
    const EMA_ALPHA: f32 = 0.2;
    const WINDOW_US: u64 = 500_000; // 500ms rolling FPS window for snappy updates
    const STALE_US: u64 = 1_200_000; // Decay FPS to 0 after 1.2s of static screen

    #[must_use]
    pub const fn new() -> Self {
        Self {
            metrics: PerfMetrics {
                capture_fps: 0.0,
                render_fps: 0.0,
                frametime_ms: 0.0,
                capture_ms: 0.0,
                composite_ms: 0.0,
                e2e_ms: 0.0,
                crop_width: 0,
                crop_height: 0,
            },
            cap_win_start_us: 0,
            cap_win_frames: 0,
            last_capture_us: None,
            ren_win_start_us: 0,
            ren_win_frames: 0,
            last_render_us: None,
        }
    }

    /// Records a newly arrived PipeWire cropped frame at monotonic timestamp `now_us`.
    pub fn record_capture(&mut self, now_us: u64, copy_us: u64, crop_w: u32, crop_h: u32) {
        self.metrics.crop_width = crop_w;
        self.metrics.crop_height = crop_h;
        let copy_duration_ms = (copy_us as f32) / 1000.0;
        self.metrics.capture_ms = ema(self.metrics.capture_ms, copy_duration_ms, Self::EMA_ALPHA);
        self.last_capture_us = Some(now_us);

        if self.cap_win_start_us == 0 {
            self.cap_win_start_us = now_us;
        }
        self.cap_win_frames += 1;
        let elapsed = now_us.saturating_sub(self.cap_win_start_us);
        if elapsed >= Self::WINDOW_US {
            self.metrics.capture_fps =
                (self.cap_win_frames as f32) * 1_000_000.0 / (elapsed as f32);
            self.cap_win_start_us = now_us;
            self.cap_win_frames = 0;
        }
    }

    /// Records a committed Wayland frame at monotonic timestamp `now_us`.
    pub fn record_render(&mut self, now_us: u64, composite_us: u64, e2e_us: Option<u64>) {
        let comp_duration_ms = (composite_us as f32) / 1000.0;
        self.metrics.composite_ms =
            ema(self.metrics.composite_ms, comp_duration_ms, Self::EMA_ALPHA);

        if let Some(latency_us) = e2e_us {
            let latency_ms = (latency_us as f32) / 1000.0;
            self.metrics.e2e_ms = ema(self.metrics.e2e_ms, latency_ms, Self::EMA_ALPHA);
        }

        if let Some(prev) = self.last_render_us {
            let dt = now_us.saturating_sub(prev);
            if dt > 0 && dt < 1_000_000 {
                let frame_dt_ms = (dt as f32) / 1000.0;
                self.metrics.frametime_ms =
                    ema(self.metrics.frametime_ms, frame_dt_ms, Self::EMA_ALPHA);
            }
        }
        self.last_render_us = Some(now_us);

        if self.ren_win_start_us == 0 {
            self.ren_win_start_us = now_us;
        }
        self.ren_win_frames += 1;
        let elapsed = now_us.saturating_sub(self.ren_win_start_us);
        if elapsed >= Self::WINDOW_US {
            self.metrics.render_fps =
                (self.ren_win_frames as f32) * 1_000_000.0 / (elapsed as f32);
            self.ren_win_start_us = now_us;
            self.ren_win_frames = 0;
        }
    }

    /// Decays FPS to zero smoothly if no frames arrived for > 1.2s (e.g., static screen).
    pub fn decay_if_stale(&mut self, now_us: u64) {
        if let Some(last_cap) = self.last_capture_us {
            if now_us.saturating_sub(last_cap) > Self::STALE_US {
                self.metrics.capture_fps = 0.0;
                self.cap_win_frames = 0;
                self.cap_win_start_us = 0;
            }
        }
        if let Some(last_ren) = self.last_render_us {
            if now_us.saturating_sub(last_ren) > Self::STALE_US {
                self.metrics.render_fps = 0.0;
                self.ren_win_frames = 0;
                self.ren_win_start_us = 0;
            }
        }
    }

    /// Returns the latest snapshot of metrics.
    #[must_use]
    pub const fn snapshot(&self) -> PerfMetrics {
        self.metrics
    }
}

/// Aggregated min / avg / p95 / max statistics over a slice of scalar telemetry samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct StatSummary {
    pub min: f32,
    pub avg: f32,
    pub p95: f32,
    pub max: f32,
}

impl StatSummary {
    /// Computes `min`, `avg`, nearest-rank `p95`, and `max` over finite samples.
    /// Returns all zeroes when `samples` is empty or contains no finite values.
    #[must_use]
    pub fn from_samples(samples: &[f32]) -> Self {
        let mut vals: Vec<f32> = samples.iter().copied().filter(|v| v.is_finite()).collect();
        if vals.is_empty() {
            return Self::default();
        }
        vals.sort_by(f32::total_cmp);
        let len = vals.len();
        let sum: f64 = vals.iter().map(|&v| f64::from(v)).sum();
        let p95_idx = ((len * 95).div_ceil(100))
            .saturating_sub(1)
            .min(len - 1);
        Self {
            min: vals[0],
            avg: (sum / (len as f64)) as f32,
            p95: vals[p95_idx],
            max: vals[len - 1],
        }
    }
}

/// Aggregated telemetry summary across a batch of [`PerfMetrics`] samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySummary {
    pub sample_count: usize,
    pub render_fps: StatSummary,
    pub capture_fps: StatSummary,
    pub frametime_ms: StatSummary,
    pub capture_ms: StatSummary,
    pub composite_ms: StatSummary,
    pub e2e_ms: StatSummary,
}

impl TelemetrySummary {
    /// Aggregates `min`/`avg`/`p95`/`max` across `metrics`.
    #[must_use]
    pub fn from_metrics(metrics: &[PerfMetrics]) -> Self {
        let render_fps: Vec<f32> = metrics.iter().map(|m| m.render_fps).collect();
        let capture_fps: Vec<f32> = metrics.iter().map(|m| m.capture_fps).collect();
        let frametime_ms: Vec<f32> = metrics.iter().map(|m| m.frametime_ms).collect();
        let capture_ms: Vec<f32> = metrics.iter().map(|m| m.capture_ms).collect();
        let composite_ms: Vec<f32> = metrics.iter().map(|m| m.composite_ms).collect();
        let e2e_ms: Vec<f32> = metrics.iter().map(|m| m.e2e_ms).collect();
        Self {
            sample_count: metrics.len(),
            render_fps: StatSummary::from_samples(&render_fps),
            capture_fps: StatSummary::from_samples(&capture_fps),
            frametime_ms: StatSummary::from_samples(&frametime_ms),
            capture_ms: StatSummary::from_samples(&capture_ms),
            composite_ms: StatSummary::from_samples(&composite_ms),
            e2e_ms: StatSummary::from_samples(&e2e_ms),
        }
    }
}

#[inline]
fn ema(prev: f32, sample: f32, alpha: f32) -> f32 {
    if prev <= 0.0001 {
        sample
    } else {
        prev * (1.0 - alpha) + sample * alpha
    }
}

/// Formats the single-line telemetry string drawn in the HUD bar above the Magic Window.
#[must_use]
pub fn format_hud_line(
    mode: &str,
    in_zone: bool,
    target_output: &str,
    m: &PerfMetrics,
) -> String {
    let zone_tag = if in_zone { "IN" } else { "OUT" };
    format!(
        "XRAY [{mode}|{zone_tag}] FPS:{:.1}/{:.1} FT:{:.1}ms E2E:{:.2}ms (CAP:{:.2} CMP:{:.2}) {}x{} {}",
        m.render_fps,
        m.capture_fps,
        m.frametime_ms,
        m.e2e_ms,
        m.capture_ms,
        m.composite_ms,
        m.crop_width,
        m.crop_height,
        target_output
    )
}

/// Computes the crisp integer glyph scale (5x7 font) fitting both bar height and bar width.
#[must_use]
pub fn fit_hud_scale(bar_width: usize, bar_height: usize, text_len: usize) -> usize {
    let left_margin = (bar_height / 2).clamp(14, 28);
    let dot_r = (bar_height / 7).clamp(3, 7);
    let text_start_x = left_margin + dot_r + (bar_height / 5).clamp(8, 16);
    let right_pad = 12usize.min(bar_width / 16);
    let avail_w = bar_width.saturating_sub(text_start_x + right_pad);
    let max_scale_h = bar_height.saturating_sub(10) / 7;
    let max_scale_w = avail_w / (text_len.max(1) * 6);
    max_scale_h.min(max_scale_w).clamp(1, 5)
}

/// Draws a sleek dark translucent telemetry strip into rows `0..hud_height` of `dst_argb`
/// (`buf_w x total_h`, premultiplied BGRA8888), leaving a transparent gap of `gap_px`
/// right above the video frame.
pub fn draw_hud_bar(
    dst_argb: &mut [u8],
    buf_w: u32,
    hud_height: u32,
    gap_px: u32,
    text: &str,
    opacity: f32,
    highlighted: bool,
) {
    let width = buf_w as usize;
    let total_rows = (hud_height + gap_px) as usize;
    let bar_h = hud_height as usize;
    if width == 0 || bar_h == 0 || dst_argb.len() < width * total_rows * 4 {
        return;
    }

    // Clear entire HUD + gap region to transparent first
    dst_argb[..width * total_rows * 4].fill(0);

    let alpha_f = opacity.clamp(0.0, 1.0);
    if alpha_f <= 0.002 {
        return;
    }

    // Keep HUD legibly translucent even during Ghost Peek (min ~45% of its base alpha)
    let bg_px = premul_bgra(24, 16, 12, (alpha_f.max(0.45) * 0.90).clamp(0.0, 0.94));
    let accent_rgb = if highlighted {
        (0xEE, 0xD3, 0x22) // electric cyan (B, G, R)
    } else {
        (0xB8, 0xA3, 0x94) // cool slate
    };
    let border_px = premul_bgra(
        accent_rgb.0,
        accent_rgb.1,
        accent_rgb.2,
        alpha_f.max(0.55),
    );

    draw_rounded_pill(&mut dst_argb[..width * bar_h * 4], width, bar_h, bg_px, border_px);

    // Live status dot on left of HUD pill
    let left_margin = (bar_h / 2).clamp(14, 28);
    let dot_r = (bar_h / 7).clamp(3, 7);
    let dot_px = if highlighted {
        premul_bgra(0xEE, 0xD3, 0x22, alpha_f.max(0.75)) // cyan = IN zone / pinned
    } else {
        premul_bgra(0x78, 0xE0, 0x38, alpha_f.max(0.75)) // emerald = active peek
    };
    draw_filled_circle(dst_argb, width, bar_h, left_margin, bar_h / 2, dot_r, dot_px);

    // Pick crisp integer glyph scale fitting both vertically and horizontally
    let scale = fit_hud_scale(width, bar_h, text.len());
    let y0 = (bar_h.saturating_sub(7 * scale)) / 2;
    let mut pen_x = left_margin + dot_r + (bar_h / 5).clamp(8, 16);
    let advance = 6 * scale;

    let text_alpha = alpha_f.max(0.70);
    let fg_main = premul_bgra(0xF8, 0xF5, 0xF0, text_alpha);
    let fg_accent = premul_bgra(0xEE, 0xD3, 0x22, text_alpha);
    let prefix_end = text.find(']').map_or(4, |idx| idx + 1);

    for (idx, ch) in text.bytes().enumerate() {
        if pen_x + 5 * scale + 4 >= width {
            break;
        }
        let color = if idx < prefix_end { fg_accent } else { fg_main };
        draw_glyph(dst_argb, width, bar_h, pen_x, y0, scale, ch, color);
        pen_x += advance;
    }
}

/// Fast rounded pill background: row-memcpy fill + 2px border + O(r²) corner masking.
fn draw_rounded_pill(
    bar_slice: &mut [u8],
    width: usize,
    bar_h: usize,
    bg_px: [u8; 4],
    border_px: [u8; 4],
) {
    let row_bytes = width * 4;
    for px in bar_slice[..row_bytes].chunks_exact_mut(4) {
        px.copy_from_slice(&bg_px);
    }
    for py in 1..bar_h {
        bar_slice.copy_within(0..row_bytes, py * row_bytes);
    }
    if bar_h >= 4 && width >= 4 {
        for px in bar_slice[..row_bytes * 2].chunks_exact_mut(4) {
            px.copy_from_slice(&border_px);
        }
        bar_slice.copy_within(0..row_bytes * 2, (bar_h - 2) * row_bytes);
        for py in 2..bar_h.saturating_sub(2) {
            let row = py * row_bytes;
            bar_slice[row..row + 4].copy_from_slice(&border_px);
            bar_slice[row + 4..row + 8].copy_from_slice(&border_px);
            bar_slice[row + row_bytes - 8..row + row_bytes - 4].copy_from_slice(&border_px);
            bar_slice[row + row_bytes - 4..row + row_bytes].copy_from_slice(&border_px);
        }
    }
    let radius = (bar_h / 4).min(12).min(width / 4);
    if radius > 0 {
        let r_i = radius as i32;
        let radius_sq = r_i * r_i;
        let inner = (r_i - 2).max(0);
        let inner_sq = inner * inner;
        let corners = [
            (0usize, 0usize, r_i, r_i),
            (width - radius, 0usize, (width - radius) as i32 - 1, r_i),
            (0usize, bar_h - radius, r_i, (bar_h - radius) as i32 - 1),
            (
                width - radius,
                bar_h - radius,
                (width - radius) as i32 - 1,
                (bar_h - radius) as i32 - 1,
            ),
        ];
        for (ox, oy, cx, cy) in corners {
            for dy_off in 0..radius {
                let py = oy + dy_off;
                let dy = py as i32 - cy;
                let row = py * row_bytes;
                for dx_off in 0..radius {
                    let px = ox + dx_off;
                    let dx = px as i32 - cx;
                    let d2 = dx * dx + dy * dy;
                    let idx = row + px * 4;
                    if d2 > radius_sq {
                        bar_slice[idx..idx + 4].fill(0);
                    } else if d2 >= inner_sq {
                        bar_slice[idx..idx + 4].copy_from_slice(&border_px);
                    }
                }
            }
        }
    }
}

#[inline]
fn premul_bgra(blue: u32, green: u32, red: u32, alpha: f32) -> [u8; 4] {
    let alpha_u8 = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let mul = alpha_u8 + 1;
    [
        ((blue * mul) >> 8) as u8,
        ((green * mul) >> 8) as u8,
        ((red * mul) >> 8) as u8,
        alpha_u8 as u8,
    ]
}

fn draw_filled_circle(
    dst: &mut [u8],
    width: usize,
    bar_h: usize,
    cx: usize,
    cy: usize,
    radius: usize,
    color: [u8; 4],
) {
    let r_i = radius as i32;
    let r_sq = r_i * r_i;
    let y_start = cy.saturating_sub(radius);
    let y_end = (cy + radius + 1).min(bar_h);
    let x_start = cx.saturating_sub(radius);
    let x_end = (cx + radius + 1).min(width);
    for py in y_start..y_end {
        let dy = py as i32 - cy as i32;
        let row = py * width * 4;
        for px in x_start..x_end {
            let dx = px as i32 - cx as i32;
            if dx * dx + dy * dy <= r_sq {
                dst[row + px * 4..row + px * 4 + 4].copy_from_slice(&color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph(
    dst: &mut [u8],
    width: usize,
    bar_h: usize,
    pen_x: usize,
    y0: usize,
    scale: usize,
    ch: u8,
    color: [u8; 4],
) {
    let glyph = glyph_5x7(ch);
    for (gy, bits) in glyph.iter().enumerate() {
        for gx in 0..5usize {
            if (bits >> (4 - gx)) & 1 != 0 {
                for sy in 0..scale {
                    let py = y0 + gy * scale + sy;
                    if py >= bar_h {
                        continue;
                    }
                    let row = py * width * 4;
                    for sx in 0..scale {
                        let px = pen_x + gx * scale + sx;
                        if px < width {
                            dst[row + px * 4..row + px * 4 + 4].copy_from_slice(&color);
                        }
                    }
                }
            }
        }
    }
}

/// Compact 5x7 uppercase + digits + punctuation bitmap font (each byte's low 5 bits = row pixels).
const fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        b'3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        b'|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        b']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        b'>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        b'%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_tracker_computes_fps_and_latencies() {
        let mut pt = PerfTracker::new();
        for i in 0..31u64 {
            let t = 1_000_000 + i * 16_667;
            pt.record_capture(t, 250, 1668, 684);
            pt.record_render(t + 400, 300, Some(650));
        }
        let s = pt.snapshot();
        assert!(s.capture_fps > 50.0 && s.capture_fps < 70.0);
        assert!(s.render_fps > 50.0 && s.render_fps < 70.0);
        assert!((s.frametime_ms - 16.67).abs() < 0.5);
        assert!((s.capture_ms - 0.25).abs() < 0.05);
        assert!((s.composite_ms - 0.30).abs() < 0.05);
        assert!((s.e2e_ms - 0.65).abs() < 0.05);
        assert_eq!(s.crop_width, 1668);
        assert_eq!(s.crop_height, 684);
    }

    #[test]
    fn hud_bar_draws_non_zero_pixels_and_clears_gap() {
        let w = 600u32;
        let hud_h = 36u32;
        let gap = 8u32;
        let mut buf = vec![0xAAu8; (w * (hud_h + gap) * 4) as usize];
        draw_hud_bar(&mut buf, w, hud_h, gap, "XRAY [PEEK|IN] FPS:60.0", 1.0, true);
        // Gap rows must be fully cleared to transparent
        let gap_start = (w * hud_h * 4) as usize;
        assert!(buf[gap_start..].iter().all(|&b| b == 0));
        // Inside HUD bar must contain non-zero rendered text & background
        assert!(buf[..gap_start].iter().any(|&b| b > 0));
    }

    #[test]
    fn perf_tracker_decays_stale_fps_on_static_screen() {
        let mut pt = PerfTracker::new();
        for i in 0..35u64 {
            let t = 1_000_000 + i * 16_667;
            pt.record_capture(t, 200, 1668, 684);
            pt.record_render(t + 300, 250, Some(500));
        }
        assert!(pt.snapshot().capture_fps > 50.0);
        // 2 seconds later with no frames arriving (even with partial frames in window)
        pt.decay_if_stale(4_000_000);
        let stale = pt.snapshot();
        assert_eq!(stale.capture_fps, 0.0);
        assert_eq!(stale.render_fps, 0.0);
    }

    #[test]
    fn hud_line_fits_both_ultrawide_and_narrow_crops_without_clipping() {
        let metrics = PerfMetrics {
            capture_fps: 60.0,
            render_fps: 60.0,
            frametime_ms: 16.7,
            capture_ms: 0.25,
            composite_ms: 0.72,
            e2e_ms: 1.45,
            crop_width: 1668,
            crop_height: 684,
        };
        let line = format_hud_line("peek", true, "HDMI-A-1", &metrics);
        // On 1668px pip-large buffer, scale=3 should fit the entire line cleanly
        let scale_wide = fit_hud_scale(1668, 54, line.len());
        assert_eq!(scale_wide, 3);
        assert!(line.len() * 6 * scale_wide < 1668 - 44);
        // On a narrow 600px pip-small buffer, it auto-steps down so text still fits
        let scale_narrow = fit_hud_scale(600, 36, line.len());
        assert_eq!(scale_narrow, 1);
        assert!(line.len() * 6 * scale_narrow < 600 - 30);
    }

    #[test]
    fn stat_summary_handles_empty_single_and_percentiles() {
        assert_eq!(StatSummary::from_samples(&[]), StatSummary::default());
        assert_eq!(
            StatSummary::from_samples(&[f32::NAN, f32::INFINITY]),
            StatSummary::default()
        );
        let one = StatSummary::from_samples(&[4.2]);
        assert!((one.min - 4.2).abs() < 1e-5);
        assert!((one.avg - 4.2).abs() < 1e-5);
        assert!((one.p95 - 4.2).abs() < 1e-5);
        assert!((one.max - 4.2).abs() < 1e-5);

        let data: Vec<f32> = (1..=20).rev().map(|x| x as f32).collect();
        let s = StatSummary::from_samples(&data);
        assert!((s.min - 1.0).abs() < 1e-5);
        assert!((s.max - 20.0).abs() < 1e-5);
        assert!((s.avg - 10.5).abs() < 1e-5);
        assert!((s.p95 - 19.0).abs() < 1e-5);
    }

    #[test]
    fn telemetry_summary_aggregates_perf_metrics() {
        let samples = vec![
            PerfMetrics {
                capture_fps: 30.0,
                render_fps: 30.0,
                frametime_ms: 33.3,
                capture_ms: 0.2,
                composite_ms: 0.4,
                e2e_ms: 1.0,
                crop_width: 800,
                crop_height: 400,
            },
            PerfMetrics {
                capture_fps: 60.0,
                render_fps: 60.0,
                frametime_ms: 16.7,
                capture_ms: 0.4,
                composite_ms: 0.8,
                e2e_ms: 2.0,
                crop_width: 800,
                crop_height: 400,
            },
        ];
        let summary = TelemetrySummary::from_metrics(&samples);
        assert_eq!(summary.sample_count, 2);
        assert!((summary.render_fps.avg - 45.0).abs() < 1e-4);
        assert!((summary.capture_ms.min - 0.2).abs() < 1e-4);
        assert!((summary.composite_ms.max - 0.8).abs() < 1e-4);
        assert!((summary.e2e_ms.p95 - 2.0).abs() < 1e-4);
    }
}
