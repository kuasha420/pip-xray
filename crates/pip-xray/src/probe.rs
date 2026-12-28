// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Automated live daemon telemetry sampler (`pip-xray ctl probe`).
//!
//! Polls `org.kuasha.PipXray.Status` over session D-Bus and samples `/proc/<pid>/status`
//! and `/proc/<pid>/stat` in pure Rust (zero external `ps` subprocesses).

use std::fs;
use std::time::{Duration, Instant};

use pip_xray_core::{PerfMetrics, TelemetrySummary};
use serde::{Deserialize, Serialize};

use crate::ipc::send_ctl_call;

/// Linux USER_HZ clock ticks per second (standard across x86_64/aarch64 Linux).
const PROC_CLK_TCK: f64 = 100.0;

/// Options for `pip-xray ctl probe`.
#[derive(Debug, Clone)]
pub struct ProbeArgs {
    pub samples: u32,
    pub interval_ms: u64,
    pub json: bool,
    pub exercise: bool,
    pub max_e2e_ms: Option<f32>,
    pub max_cmp_ms: Option<f32>,
    pub min_fps: Option<f32>,
}

/// Deserialized subset of `org.kuasha.PipXray.Status` JSON (tolerant of pre-restart daemons).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProbeSample {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub active_slot: String,
    #[serde(default)]
    pub active_anchor: String,
    #[serde(default)]
    pub target_output: String,
    #[serde(default)]
    pub active_profile: String,
    #[serde(default)]
    pub source_output: String,
    #[serde(default)]
    pub cursor_in_zone: bool,
    #[serde(default)]
    pub opacity: f32,
    #[serde(default)]
    pub debug_hud: bool,
    #[serde(default)]
    pub perf: PerfMetrics,
}

/// Pure-Rust `/proc/<pid>` resource snapshot.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProcessStats {
    pub pid: Option<u32>,
    pub rss_kb: Option<u64>,
    pub threads: Option<u32>,
    pub cpu_pct: Option<f64>,
}

/// Full JSON report emitted by `pip-xray ctl probe --json`.
#[derive(Debug, Serialize)]
pub struct ProbeReport {
    pub samples: Vec<ProbeSample>,
    pub summary: TelemetrySummary,
    pub process: ProcessStats,
    pub exercised: bool,
    pub slo_pass: bool,
    pub slo_failures: Vec<String>,
}

/// Runs the live daemon probe, returning `(slo_pass, formatted_output)`.
pub async fn run_probe(args: &ProbeArgs) -> Result<(bool, String), String> {
    if args.samples == 0 {
        return Err("--samples must be at least 1".into());
    }

    let first_raw = send_ctl_call("Status", None).await?;
    let first: ProbeSample = serde_json::from_str(&first_raw)
        .map_err(|e| format!("failed to parse daemon Status JSON: {e}"))?;

    let initial_mode = first.mode.clone();
    let initial_hud = first.debug_hud;
    let pid = first.pid;

    let start_cpu_ticks = pid.and_then(read_proc_cpu_ticks);
    let start_time = Instant::now();

    let collect_result = collect_samples(args, first, initial_hud).await;

    // Always restore initial daemon state when --exercise was requested, even on error.
    let mut restore_err: Option<String> = None;
    if args.exercise {
        let hud_target = if initial_hud { "on" } else { "off" };
        if let Err(e) = send_ctl_call("SetMode", Some(&initial_mode)).await {
            restore_err = Some(format!("failed to restore mode '{initial_mode}': {e}"));
        }
        if let Err(e) = send_ctl_call("SetHud", Some(hud_target)).await {
            let msg = format!("failed to restore hud '{hud_target}': {e}");
            restore_err = Some(match restore_err {
                Some(prev) => format!("{prev}; {msg}"),
                None => msg,
            });
        }
    }

    let samples = match collect_result {
        Ok(s) => s,
        Err(collect_err) => {
            return Err(match restore_err {
                Some(r_err) => format!("{collect_err}; {r_err}"),
                None => collect_err,
            });
        }
    };
    if let Some(err) = restore_err {
        return Err(err);
    }

    let elapsed_s = start_time.elapsed().as_secs_f64();
    let end_cpu_ticks = pid.and_then(read_proc_cpu_ticks);
    let process = read_process_stats(pid, start_cpu_ticks, end_cpu_ticks, elapsed_s);

    let perf_vec: Vec<PerfMetrics> = samples.iter().map(|s| s.perf).collect();
    let summary = TelemetrySummary::from_metrics(&perf_vec);

    let mut slo_failures = Vec::new();
    if let Some(max_e2e) = args.max_e2e_ms {
        if summary.e2e_ms.p95 > max_e2e {
            slo_failures.push(format!(
                "e2e_ms p95 {:.2} > max {:.2}",
                summary.e2e_ms.p95, max_e2e
            ));
        }
    }
    if let Some(max_cmp) = args.max_cmp_ms {
        if summary.composite_ms.p95 > max_cmp {
            slo_failures.push(format!(
                "composite_ms p95 {:.2} > max {:.2}",
                summary.composite_ms.p95, max_cmp
            ));
        }
    }
    if let Some(min_fps) = args.min_fps {
        if summary.render_fps.avg < min_fps {
            slo_failures.push(format!(
                "render_fps avg {:.1} < min {:.1}",
                summary.render_fps.avg, min_fps
            ));
        }
    }
    let slo_pass = slo_failures.is_empty();

    let report = ProbeReport {
        samples,
        summary,
        process,
        exercised: args.exercise,
        slo_pass,
        slo_failures,
    };

    if args.json {
        let s = serde_json::to_string_pretty(&report)
            .map_err(|e| format!("failed to serialize probe report: {e}"))?;
        Ok((slo_pass, s))
    } else {
        Ok((slo_pass, format_human_report(&report)))
    }
}

async fn collect_samples(
    args: &ProbeArgs,
    first: ProbeSample,
    initial_hud: bool,
) -> Result<Vec<ProbeSample>, String> {
    let mut samples = Vec::with_capacity(args.samples as usize);

    if args.exercise {
        send_ctl_call("SetMode", Some("pin")).await?;
        let toggled = if initial_hud { "off" } else { "on" };
        send_ctl_call("SetHud", Some(toggled)).await?;
        tokio::time::sleep(Duration::from_millis(args.interval_ms.min(250))).await;
        send_ctl_call("SetHud", Some("on")).await?;
    } else {
        samples.push(first);
    }

    while samples.len() < args.samples as usize {
        if !samples.is_empty() || args.exercise {
            tokio::time::sleep(Duration::from_millis(args.interval_ms)).await;
        }
        let raw = send_ctl_call("Status", None).await?;
        let sample: ProbeSample = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse daemon Status JSON: {e}"))?;
        samples.push(sample);
    }

    Ok(samples)
}

fn read_process_stats(
    pid: Option<u32>,
    start_ticks: Option<u64>,
    end_ticks: Option<u64>,
    elapsed_s: f64,
) -> ProcessStats {
    let Some(pid) = pid else {
        return ProcessStats::default();
    };
    let (rss_kb, threads) = read_proc_status(pid);
    let cpu_pct = match (start_ticks, end_ticks) {
        (Some(t0), Some(t1)) if elapsed_s > 0.001 && t1 >= t0 => {
            let delta_s = ((t1 - t0) as f64) / PROC_CLK_TCK;
            Some(((delta_s / elapsed_s) * 100.0 * 100.0).round() / 100.0)
        }
        _ => None,
    };
    ProcessStats {
        pid: Some(pid),
        rss_kb,
        threads,
        cpu_pct,
    }
}

fn read_proc_status(pid: u32) -> (Option<u64>, Option<u32>) {
    let Ok(text) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return (None, None);
    };
    let mut rss_kb = None;
    let mut threads = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kb = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        }
    }
    (rss_kb, threads)
}

fn read_proc_cpu_ticks(pid: u32) -> Option<u64> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the closing ')' of comm: index 0 is state (field 3),
    // index 11 is utime (field 14), index 12 is stime (field 15).
    let after_comm = text.rsplit_once(')')?.1;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

fn format_human_report(report: &ProbeReport) -> String {
    let s = &report.summary;
    let p = &report.process;
    let pid_str = p
        .pid
        .map_or_else(|| "unavailable".into(), |v| v.to_string());
    let rss_str = p
        .rss_kb
        .map_or_else(|| "n/a".into(), |v| format!("{v} kB"));
    let thr_str = p.threads.map_or_else(|| "n/a".into(), |v| v.to_string());
    let cpu_str = p
        .cpu_pct
        .map_or_else(|| "n/a".into(), |v| format!("{v:.2}%"));
    let slo_str = if report.slo_pass {
        "PASS".to_string()
    } else {
        format!("FAIL ({})", report.slo_failures.join("; "))
    };
    format!(
        "pip-xray ctl probe ({} samples, exercised={})\n  \
         FPS:  min {:.1} | avg {:.1} | p95 {:.1} | max {:.1}\n  \
         FT:   min {:.2} | avg {:.2} | p95 {:.2} | max {:.2} ms\n  \
         CAP:  min {:.2} | avg {:.2} | p95 {:.2} | max {:.2} ms\n  \
         CMP:  min {:.2} | avg {:.2} | p95 {:.2} | max {:.2} ms\n  \
         E2E:  min {:.2} | avg {:.2} | p95 {:.2} | max {:.2} ms\n  \
         PROC: pid={pid_str} rss={rss_str} threads={thr_str} cpu={cpu_str}\n  \
         SLO:  {slo_str}",
        s.sample_count,
        report.exercised,
        s.render_fps.min,
        s.render_fps.avg,
        s.render_fps.p95,
        s.render_fps.max,
        s.frametime_ms.min,
        s.frametime_ms.avg,
        s.frametime_ms.p95,
        s.frametime_ms.max,
        s.capture_ms.min,
        s.capture_ms.avg,
        s.capture_ms.p95,
        s.capture_ms.max,
        s.composite_ms.min,
        s.composite_ms.avg,
        s.composite_ms.p95,
        s.composite_ms.max,
        s.e2e_ms.min,
        s.e2e_ms.avg,
        s.e2e_ms.p95,
        s.e2e_ms.max,
    )
}
