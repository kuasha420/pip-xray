// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Hermetic, offline micro-benchmark for `copy_strided_crop_into`, `composite_video_frame`,
//! `draw_hud_bar`, and `PerfTracker` using synthetic BGRA frames (zero Wayland/PipeWire).

use std::hint::black_box;
use std::time::Instant;

use pip_xray_core::composite::{composite_video_frame, FrameStyle};
use pip_xray_core::{
    copy_strided_crop_into, draw_hud_bar, format_hud_line, PerfTracker, RevealMode, StatSummary,
};
use serde::Serialize;

const BENCH_HUD_HEIGHT: u32 = 36;
const BENCH_HUD_GAP: u32 = 8;

/// Options for `pip-xray bench`.
#[derive(Debug, Clone)]
pub struct BenchArgs {
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub opacity: f32,
    pub no_hud: bool,
    pub json: bool,
    pub max_cap_ms: Option<f32>,
    pub max_cmp_ms: Option<f32>,
}

/// JSON report emitted by `pip-xray bench --json`.
#[derive(Debug, Serialize)]
pub struct BenchReport {
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub opacity: f32,
    pub hud: bool,
    pub cap_avg_ms: f32,
    pub cap_p95_ms: f32,
    pub cmp_avg_ms: f32,
    pub cmp_p95_ms: f32,
    pub total_avg_ms: f32,
    pub est_max_fps: f32,
    pub slo_pass: bool,
}

fn build_synthetic_bgra(width: u32, height: u32) -> Vec<u8> {
    let stride = (width as usize) * 4;
    let mut buf = vec![0u8; stride * (height as usize)];
    for y in 0..height as usize {
        let row = y * stride;
        for x in 0..width as usize {
            let off = row + x * 4;
            buf[off] = ((x * 3 + y) & 0xFF) as u8;
            buf[off + 1] = ((x + y * 5) & 0xFF) as u8;
            buf[off + 2] = ((x ^ y) & 0xFF) as u8;
            buf[off + 3] = 0xFF;
        }
    }
    buf
}

fn format_report(report: &BenchReport, json: bool) -> Result<String, String> {
    if json {
        return serde_json::to_string_pretty(report)
            .map_err(|e| format!("failed to serialize bench report: {e}"));
    }
    let status = if report.slo_pass { "PASS" } else { "FAIL" };
    Ok(format!(
        "pip-xray bench ({} frames, {}x{}, opacity={:.2}, hud={})\n  \
         CAP:   avg {:.3} ms | p95 {:.3} ms\n  \
         CMP:   avg {:.3} ms | p95 {:.3} ms\n  \
         TOTAL: avg {:.3} ms | est max {:.1} FPS\n  \
         SLO:   {status}",
        report.frames,
        report.width,
        report.height,
        report.opacity,
        report.hud,
        report.cap_avg_ms,
        report.cap_p95_ms,
        report.cmp_avg_ms,
        report.cmp_p95_ms,
        report.total_avg_ms,
        report.est_max_fps,
    ))
}

/// Runs the offline micro-benchmark and returns `(slo_pass, formatted_output)`.
pub fn run_bench(args: &BenchArgs) -> Result<(bool, String), String> {
    if args.frames == 0 {
        return Err("--frames must be at least 1".into());
    }
    if args.width == 0 || args.height == 0 {
        return Err("--width and --height must be at least 1".into());
    }

    let opacity = args.opacity.clamp(0.0, 1.0);
    let hud = !args.no_hud;
    let src_pad_x = 128u32;
    let src_pad_y = 64u32;
    let src_w = args.width + src_pad_x;
    let stride = (src_w as usize) * 4;
    let crop_x = (src_pad_x / 2) as usize;
    let crop_y = (src_pad_y / 2) as usize;

    let src_full = build_synthetic_bgra(src_w, args.height + src_pad_y);
    let hud_rows = if hud {
        BENCH_HUD_HEIGHT + BENCH_HUD_GAP
    } else {
        0
    };
    let mut crop_buf = Vec::with_capacity((args.width as usize) * (args.height as usize) * 4);
    let mut dst_buf = vec![0u8; (args.width as usize) * ((args.height + hud_rows) as usize) * 4];
    let hud_byte_offset = (args.width as usize) * (hud_rows as usize) * 4;

    let style = FrameStyle {
        opacity,
        mode: RevealMode::Peek,
        revealed: true,
        border_glow: true,
        corner_radius: 12,
    };

    let mut tracker = PerfTracker::new();
    let mut cap_samples = Vec::with_capacity(args.frames as usize);
    let mut comp_samples = Vec::with_capacity(args.frames as usize);

    for i in 0..args.frames {
        let t0 = Instant::now();
        copy_strided_crop_into(
            &mut crop_buf,
            black_box(&src_full),
            stride,
            crop_x,
            crop_y,
            args.width,
            args.height,
        );
        let cap_dur = t0.elapsed();
        let cap_us = cap_dur.as_micros() as u64;
        cap_samples.push(cap_dur.as_secs_f32() * 1000.0);

        let now_us = 1_000_000 + u64::from(i) * 16_667;
        tracker.record_capture(now_us, cap_us, args.width, args.height);

        let t1 = Instant::now();
        composite_video_frame(
            black_box(&crop_buf),
            black_box(&mut dst_buf[hud_byte_offset..]),
            args.width,
            args.height,
            style,
        );
        if hud {
            let line = format_hud_line("peek", true, "BENCH", &tracker.snapshot());
            draw_hud_bar(
                black_box(&mut dst_buf[..hud_byte_offset]),
                args.width,
                BENCH_HUD_HEIGHT,
                BENCH_HUD_GAP,
                &line,
                opacity.max(0.5),
                true,
            );
        }
        let comp_dur = t1.elapsed();
        let comp_us = comp_dur.as_micros() as u64;
        comp_samples.push(comp_dur.as_secs_f32() * 1000.0);

        tracker.record_render(now_us + cap_us + comp_us, comp_us, Some(cap_us + comp_us));
    }

    let cap_stats = StatSummary::from_samples(&cap_samples);
    let comp_stats = StatSummary::from_samples(&comp_samples);
    let total_avg_ms = cap_stats.avg + comp_stats.avg;
    let est_max_fps = if total_avg_ms > 0.0 {
        1000.0 / total_avg_ms
    } else {
        0.0
    };

    let capture_ok = args.max_cap_ms.map_or(true, |limit| cap_stats.p95 <= limit);
    let composite_ok = args.max_cmp_ms.map_or(true, |limit| comp_stats.p95 <= limit);
    let slo_pass = capture_ok && composite_ok;

    let report = BenchReport {
        frames: args.frames,
        width: args.width,
        height: args.height,
        opacity,
        hud,
        cap_avg_ms: round3(cap_stats.avg),
        cap_p95_ms: round3(cap_stats.p95),
        cmp_avg_ms: round3(comp_stats.avg),
        cmp_p95_ms: round3(comp_stats.p95),
        total_avg_ms: round3(total_avg_ms),
        est_max_fps: (est_max_fps * 10.0).round() / 10.0,
        slo_pass,
    };

    Ok((slo_pass, format_report(&report, args.json)?))
}

#[inline]
fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}
