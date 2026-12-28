// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! High-throughput premultiplied ARGB8888 compositor for Wayland `wl_shm` surfaces.
//!
//! Optimized for zero-division inner loops (AVX2/SSE2 auto-vectorizable) and O(w + h + r²)
//! border/corner stamping rather than per-pixel branching over megapixel frames.

use crate::geometry::NormalizedRect;
use crate::state::RevealMode;

/// Copies ONLY the cropped sub-rectangle rows from `src` into reusable buffer `dst`
/// completely outside any lock (compiles to contiguous per-row `memcpy`).
pub fn copy_strided_crop_into(
    dst: &mut Vec<u8>,
    src: &[u8],
    stride: usize,
    crop_x: usize,
    crop_y: usize,
    crop_w: u32,
    crop_h: u32,
) {
    let row_bytes = (crop_w as usize) * 4;
    let total = row_bytes * (crop_h as usize);
    if row_bytes == 0 || total == 0 {
        dst.clear();
        return;
    }
    if dst.len() != total {
        dst.resize(total, 0);
    }
    let x_off = crop_x * 4;
    for (row_idx, dst_row) in dst.chunks_exact_mut(row_bytes).enumerate() {
        let src_start = (crop_y + row_idx) * stride + x_off;
        let src_end = src_start + row_bytes;
        if src_end <= src.len() {
            dst_row.copy_from_slice(&src[src_start..src_end]);
        } else {
            dst_row.fill(0);
        }
    }
}

/// Visual styling parameters for the projected Magic Window frame.
#[derive(Debug, Clone, Copy)]
pub struct FrameStyle {
    pub opacity: f32,
    pub mode: RevealMode,
    pub revealed: bool,
    pub border_glow: bool,
    pub corner_radius: u32,
}

/// Composites a BGRA/BGRx source image (`width x height`) into a premultiplied Wayland
/// `ARGB8888` destination buffer (`[B, G, R, A]` in little-endian memory).
///
/// Uses a division-free linear pass for interior pixels and stamps only the border and
/// four corner squares afterwards, keeping 1.1M-pixel compositing well under 0.5 ms.
#[allow(clippy::too_many_lines)]
pub fn composite_video_frame(
    src_bgra: &[u8],
    dst_argb: &mut [u8],
    width: u32,
    height: u32,
    style: FrameStyle,
) {
    let w = width as usize;
    let h = height as usize;
    let expected = w * h * 4;
    if dst_argb.len() < expected || w == 0 || h == 0 {
        return;
    }

    let alpha_u32 = (style.opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
    if alpha_u32 == 0 {
        dst_argb[..expected].fill(0);
        return;
    }

    let dst = &mut dst_argb[..expected];
    let has_src = src_bgra.len() >= expected;

    // 1. Tight linear interior blit (SWAR u32 chunks, zero per-pixel branches/divisions)
    if has_src {
        let src = &src_bgra[..expected];
        if alpha_u32 >= 255 {
            // Opaque fast path: u32 OR with 0xFF00_0000 (auto-vectorizes to AVX2 vpor)
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let px = u32::from_le_bytes([s[0], s[1], s[2], s[3]]) | 0xFF00_0000;
                d.copy_from_slice(&px.to_le_bytes());
            }
        } else {
            // Bit-exact SWAR division-free premultiplication: (c * (alpha + 1)) >> 8
            // Packs B & R in one u32 multiply without inter-lane carry (max 255*255 = 65025 <= 65535)
            let a_mul = alpha_u32 + 1;
            let alpha_hi = alpha_u32 << 24;
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let px = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                let rb = ((px & 0x00FF_00FF) * a_mul) >> 8;
                let green = ((px >> 8) & 0x0000_00FF) * a_mul;
                let out = (rb & 0x00FF_00FF) | (green & 0x0000_FF00) | alpha_hi;
                d.copy_from_slice(&out.to_le_bytes());
            }
        }
    } else {
        // Neutral dark placeholder before the first PipeWire frame arrives
        let a_mul = alpha_u32 + 1;
        let px = [
            ((0x22u32 * a_mul) >> 8) as u8,
            ((0x1Au32 * a_mul) >> 8) as u8,
            ((0x14u32 * a_mul) >> 8) as u8,
            alpha_u32 as u8,
        ];
        for d in dst.chunks_exact_mut(4) {
            d.copy_from_slice(&px);
        }
    }

    // 2. O(w + h) border pass
    let border_px = if style.border_glow {
        3usize.min(w / 2).min(h / 2)
    } else {
        0
    };
    let border_rgba = {
        let (br, bg, bb) = match (style.mode, style.revealed) {
            (RevealMode::Pin, _) => (0xF5u32, 0xBFu32, 0x38u32), // warm amber
            (_, true) => (0x22u32, 0xD3u32, 0xEEu32),            // electric cyan
            (_, false) => (0x94u32, 0xA3u32, 0xB8u32),           // subtle cool slate
        };
        let ba = if style.revealed || style.mode == RevealMode::Pin {
            alpha_u32.max(200)
        } else {
            (alpha_u32 + 48).min(255)
        };
        let bm = ba + 1;
        [
            ((bb * bm) >> 8) as u8,
            ((bg * bm) >> 8) as u8,
            ((br * bm) >> 8) as u8,
            ba as u8,
        ]
    };

    if border_px > 0 {
        // Top & bottom border bands
        for y in 0..border_px {
            let top_row = y * w * 4;
            let bot_row = (h - 1 - y) * w * 4;
            for x in 0..w {
                dst[top_row + x * 4..top_row + x * 4 + 4].copy_from_slice(&border_rgba);
                dst[bot_row + x * 4..bot_row + x * 4 + 4].copy_from_slice(&border_rgba);
            }
        }
        // Left & right vertical border bands
        for y in border_px..(h - border_px) {
            let row = y * w * 4;
            for x in 0..border_px {
                dst[row + x * 4..row + x * 4 + 4].copy_from_slice(&border_rgba);
                let rx = w - 1 - x;
                dst[row + rx * 4..row + rx * 4 + 4].copy_from_slice(&border_rgba);
            }
        }
    }

    // 3. O(r^2) corner rounding pass over ONLY the 4 tiny corner squares
    let radius = (style.corner_radius as usize).min(w / 4).min(h / 4);
    if radius > 0 {
        let r_i = radius as i32;
        let r_sq = r_i * r_i;
        let inner = (r_i - border_px as i32).max(0);
        let inner_sq = inner * inner;
        let corners = [
            (0usize, 0usize, r_i, r_i),
            (w - radius, 0usize, (w - radius) as i32 - 1, r_i),
            (0usize, h - radius, r_i, (h - radius) as i32 - 1),
            (
                w - radius,
                h - radius,
                (w - radius) as i32 - 1,
                (h - radius) as i32 - 1,
            ),
        ];
        for (ox, oy, cx, cy) in corners {
            for dy_off in 0..radius {
                let y = oy + dy_off;
                let dy = y as i32 - cy;
                let row = y * w * 4;
                for dx_off in 0..radius {
                    let x = ox + dx_off;
                    let dx = x as i32 - cx;
                    let d2 = dx * dx + dy * dy;
                    let idx = row + x * 4;
                    if d2 > r_sq {
                        dst[idx..idx + 4].fill(0);
                    } else if border_px > 0 && d2 >= inner_sq {
                        dst[idx..idx + 4].copy_from_slice(&border_rgba);
                    }
                }
            }
        }
    }
}

/// Renders the full-screen interactive calibration overlay directly on the PIP source monitor.
pub fn render_calibrator_overlay(
    dst_argb: &mut [u8],
    width: u32,
    height: u32,
    rect: NormalizedRect,
) {
    let expected = (width as usize) * (height as usize) * 4;
    if dst_argb.len() < expected {
        return;
    }

    let px = rect.to_pixel_rect(width, height);
    let x0 = px.x.max(0) as u32;
    let y0 = px.y.max(0) as u32;
    let x1 = (x0 + px.width).min(width);
    let y1 = (y0 + px.height).min(height);

    let border: u32 = 4;
    let handle: u32 = 16;

    let veil = [
        ((22u32 * 110) / 255) as u8,
        ((14u32 * 110) / 255) as u8,
        ((10u32 * 110) / 255) as u8,
        110u8,
    ];
    let cyan = [0xEEu8, 0xD3u8, 0x22u8, 0xFFu8];
    let amber = [0x38u8, 0xBFu8, 0xF5u8, 0xFFu8];
    let inner_tint = [
        ((238u32 * 24) / 255) as u8,
        ((211u32 * 24) / 255) as u8,
        ((34u32 * 24) / 255) as u8,
        24u8,
    ];

    for y in 0..height {
        let row_off = (y as usize) * (width as usize) * 4;
        for x in 0..width {
            let idx = row_off + (x as usize) * 4;
            let inside = x >= x0 && x < x1 && y >= y0 && y < y1;
            if !inside {
                dst_argb[idx..idx + 4].copy_from_slice(&veil);
                continue;
            }

            let near_left = x - x0 < border;
            let near_right = x1.saturating_sub(1 + x) < border;
            let near_top = y - y0 < border;
            let near_bottom = y1.saturating_sub(1 + y) < border;

            let in_corner_h = (x - x0 < handle) || (x1.saturating_sub(1 + x) < handle);
            let in_corner_v = (y - y0 < handle) || (y1.saturating_sub(1 + y) < handle);

            if (near_left || near_right || near_top || near_bottom) && in_corner_h && in_corner_v {
                dst_argb[idx..idx + 4].copy_from_slice(&amber);
            } else if near_left || near_right || near_top || near_bottom {
                dst_argb[idx..idx + 4].copy_from_slice(&cyan);
            } else {
                dst_argb[idx..idx + 4].copy_from_slice(&inner_tint);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_opacity_clears_buffer_to_transparent() {
        let src = vec![0xFFu8; 16 * 16 * 4];
        let mut dst = vec![0xAAu8; 16 * 16 * 4];
        composite_video_frame(
            &src,
            &mut dst,
            16,
            16,
            FrameStyle {
                opacity: 0.0,
                mode: RevealMode::Xray,
                revealed: false,
                border_glow: true,
                corner_radius: 4,
            },
        );
        assert!(dst.iter().all(|&b| b == 0));
    }

    #[test]
    fn half_opacity_premultiplies_center_pixel() {
        let mut src = vec![0u8; 32 * 32 * 4];
        for px in src.chunks_exact_mut(4) {
            px[0] = 200; // B
            px[1] = 100; // G
            px[2] = 50; // R
            px[3] = 255;
        }
        let mut dst = vec![0u8; 32 * 32 * 4];
        composite_video_frame(
            &src,
            &mut dst,
            32,
            32,
            FrameStyle {
                opacity: 0.5,
                mode: RevealMode::Peek,
                revealed: false,
                border_glow: false,
                corner_radius: 0,
            },
        );
        let center = (16 * 32 + 16) * 4;
        assert_eq!(dst[center + 3], 128);
        assert!((i32::from(dst[center]) - 100).abs() <= 1);
        assert!((i32::from(dst[center + 1]) - 50).abs() <= 1);
        assert!((i32::from(dst[center + 2]) - 25).abs() <= 1);
    }

    #[test]
    fn full_opacity_preserves_rgb_and_sets_alpha_255() {
        let src = vec![10, 20, 30, 0, 40, 50, 60, 0, 70, 80, 90, 0, 100, 110, 120, 0];
        let mut dst = vec![0u8; 16];
        composite_video_frame(
            &src,
            &mut dst,
            2,
            2,
            FrameStyle {
                opacity: 1.0,
                mode: RevealMode::Pin,
                revealed: true,
                border_glow: false,
                corner_radius: 0,
            },
        );
        assert_eq!(&dst[0..4], &[10, 20, 30, 255]);
        assert_eq!(&dst[12..16], &[100, 110, 120, 255]);
    }

    #[test]
    fn swar_premultiply_matches_scalar_formula_exactly_on_edge_values() {
        let samples: &[[u8; 4]] = &[
            [0, 0, 0, 255],
            [1, 127, 255, 0],
            [255, 255, 255, 255],
            [254, 128, 1, 99],
            [42, 199, 255, 17],
            [200, 100, 50, 255],
        ];
        let mut src = Vec::with_capacity(samples.len() * 4);
        for px in samples {
            src.extend_from_slice(px);
        }
        let mut dst = vec![0u8; src.len()];
        for alpha_u8 in [1u32, 41, 128, 254] {
            let opacity = (alpha_u8 as f32) / 255.0;
            composite_video_frame(
                &src,
                &mut dst,
                samples.len() as u32,
                1,
                FrameStyle {
                    opacity,
                    mode: RevealMode::Peek,
                    revealed: false,
                    border_glow: false,
                    corner_radius: 0,
                },
            );
            let a_mul = alpha_u8 + 1;
            for (i, s) in samples.iter().enumerate() {
                let d = &dst[i * 4..i * 4 + 4];
                assert_eq!(d[0], ((u32::from(s[0]) * a_mul) >> 8) as u8);
                assert_eq!(d[1], ((u32::from(s[1]) * a_mul) >> 8) as u8);
                assert_eq!(d[2], ((u32::from(s[2]) * a_mul) >> 8) as u8);
                assert_eq!(d[3], alpha_u8 as u8);
            }
        }
    }

    #[test]
    fn calibrator_renders_border_and_veil() {
        let mut dst = vec![0u8; 100 * 100 * 4];
        let rect = NormalizedRect::new(0.5, 0.5, 0.5, 0.5).unwrap();
        render_calibrator_overlay(&mut dst, 100, 100, rect);
        assert_eq!(dst[3], 110);
        let corner = (50 * 100 + 50) * 4;
        assert_eq!(dst[corner + 3], 255);
        assert_eq!(dst[corner + 2], 0xF5);
        let inner = (75 * 100 + 75) * 4;
        assert_eq!(dst[inner + 3], 24);
    }

    #[test]
    fn copy_strided_crop_extracts_exact_subrect_and_zero_fills_oob() {
        // 4x3 image with stride = 20 bytes (4 px * 4 + 4 bytes padding)
        let stride = 20usize;
        let mut src = vec![0u8; stride * 3];
        for y in 0..3usize {
            for x in 0..4usize {
                let off = y * stride + x * 4;
                src[off] = (x * 10 + y) as u8;
                src[off + 1] = 0x11;
                src[off + 2] = 0x22;
                src[off + 3] = 0xFF;
            }
        }
        let mut dst = Vec::new();
        copy_strided_crop_into(&mut dst, &src, stride, 1, 1, 2, 2);
        assert_eq!(dst.len(), 2 * 2 * 4);
        assert_eq!(&dst[0..4], &[11, 0x11, 0x22, 0xFF]);
        assert_eq!(&dst[4..8], &[21, 0x11, 0x22, 0xFF]);
        assert_eq!(&dst[8..12], &[12, 0x11, 0x22, 0xFF]);
        assert_eq!(&dst[12..16], &[22, 0x11, 0x22, 0xFF]);

        // Out-of-bounds row is zero-filled
        copy_strided_crop_into(&mut dst, &src, stride, 0, 5, 2, 1);
        assert_eq!(dst.len(), 2 * 4);
        assert!(dst.iter().all(|&b| b == 0));

        // Zero dimension clears dst
        copy_strided_crop_into(&mut dst, &src, stride, 0, 0, 0, 2);
        assert_eq!(dst, [] as [u8; 0]);
    }
}
