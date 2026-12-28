// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Fast, hermetic black-box CLI contract tests for the `pip-xray` binary.
//!
//! Never interacts with or terminates any live user `pip-xray` daemon.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pip_xray_core::Config;
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_pip-xray");

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("pip-xray-cli-test-{label}-{pid}-{nanos}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn help_pages_exit_zero_and_document_mvp_commands() {
    let top = Command::new(BIN).arg("--help").output().expect("run --help");
    assert!(top.status.success(), "--help failed: {top:?}");
    let top_out = String::from_utf8_lossy(&top.stdout);
    for needle in ["run", "ctl", "bench", "doctor", "init-config", "calibrate"] {
        assert!(
            top_out.contains(needle),
            "top-level --help missing `{needle}`:\n{top_out}"
        );
    }

    let run_help = Command::new(BIN)
        .args(["run", "--help"])
        .output()
        .expect("run --help");
    assert!(run_help.status.success());
    let run_out = String::from_utf8_lossy(&run_help.stdout);
    assert!(
        run_out.contains("--replace"),
        "run --help missing --replace:\n{run_out}"
    );

    let ctl_help = Command::new(BIN)
        .args(["ctl", "--help"])
        .output()
        .expect("ctl --help");
    assert!(ctl_help.status.success());
    let ctl_out = String::from_utf8_lossy(&ctl_help.stdout);
    assert!(
        ctl_out.contains("probe"),
        "ctl --help missing probe:\n{ctl_out}"
    );
    assert!(
        ctl_out.contains("anchor"),
        "ctl --help missing anchor:\n{ctl_out}"
    );

    let anchor_help = Command::new(BIN)
        .args(["ctl", "anchor", "--help"])
        .output()
        .expect("ctl anchor --help");
    assert!(anchor_help.status.success());
    let anchor_out = String::from_utf8_lossy(&anchor_help.stdout);
    for needle in ["top-left", "top-right", "bottom-left", "bottom-right", "center", "cycle"] {
        assert!(
            anchor_out.contains(needle),
            "ctl anchor --help missing `{needle}`:\n{anchor_out}"
        );
    }

    let quit_help = Command::new(BIN)
        .args(["ctl", "quit", "--help"])
        .output()
        .expect("ctl quit --help");
    assert!(quit_help.status.success());
    let quit_out = String::from_utf8_lossy(&quit_help.stdout);
    assert!(
        quit_out.contains("--if-running"),
        "ctl quit --help missing --if-running:\n{quit_out}"
    );

    for sub in ["bench", "doctor"] {
        let out = Command::new(BIN)
            .args([sub, "--help"])
            .output()
            .expect("subcommand --help");
        assert!(out.status.success(), "{sub} --help failed");
    }
}

#[test]
fn init_config_writes_valid_toml_and_refuses_overwrite_without_force() {
    let tmp = TempDir::new("init-config");
    let cfg_path = tmp.path.join("config.toml");

    let first = Command::new(BIN)
        .args(["init-config", "--config"])
        .arg(&cfg_path)
        .output()
        .expect("first init-config");
    assert!(
        first.status.success(),
        "init-config failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let raw = fs::read_to_string(&cfg_path).expect("read generated config");
    let parsed = Config::from_toml(&raw).expect("generated config must be valid TOML");
    assert!(parsed.behavior.debug_hud);
    assert_eq!(parsed.behavior.idle_peek_fps, 15);

    let second = Command::new(BIN)
        .args(["init-config", "--config"])
        .arg(&cfg_path)
        .output()
        .expect("second init-config without --force");
    assert!(
        !second.status.success(),
        "init-config must refuse overwrite without --force"
    );

    let forced = Command::new(BIN)
        .args(["init-config", "--force", "--config"])
        .arg(&cfg_path)
        .output()
        .expect("forced init-config");
    assert!(
        forced.status.success(),
        "init-config --force failed: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
}

#[test]
fn bench_json_outputs_telemetry_and_enforces_slo_exit_code_2() {
    let ok = Command::new(BIN)
        .args([
            "bench", "--frames", "10", "--width", "320", "--height", "180", "--json",
        ])
        .output()
        .expect("run bench --json");
    assert!(
        ok.status.success(),
        "bench --json failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let v: Value = serde_json::from_slice(&ok.stdout).expect("bench JSON must parse");
    for key in [
        "frames",
        "width",
        "height",
        "opacity",
        "hud",
        "cap_avg_ms",
        "cap_p95_ms",
        "cmp_avg_ms",
        "cmp_p95_ms",
        "total_avg_ms",
        "est_max_fps",
        "slo_pass",
    ] {
        assert!(v.get(key).is_some(), "bench JSON missing `{key}`: {v}");
    }
    assert_eq!(v["frames"].as_u64(), Some(10));
    assert_eq!(v["width"].as_u64(), Some(320));
    assert_eq!(v["height"].as_u64(), Some(180));
    assert_eq!(v["slo_pass"].as_bool(), Some(true));

    // Impossible SLO must exit with code 2 and report slo_pass: false
    let fail = Command::new(BIN)
        .args([
            "bench",
            "--frames",
            "10",
            "--width",
            "320",
            "--height",
            "180",
            "--json",
            "--max-cmp-ms",
            "0.00001",
        ])
        .output()
        .expect("run bench failing SLO");
    assert_eq!(
        fail.status.code(),
        Some(2),
        "SLO failure must exit with code 2, got {:?}",
        fail.status.code()
    );
    let fv: Value = serde_json::from_slice(&fail.stdout).expect("failing bench JSON must parse");
    assert_eq!(fv["slo_pass"].as_bool(), Some(false));
}

#[test]
fn ctl_quit_if_running_never_touches_live_daemon_and_handles_absent_daemon() {
    // Prefer an isolated session D-Bus so any live user daemon is never touched.
    if let Ok(out) = Command::new("dbus-run-session")
        .args(["--", BIN, "ctl", "quit", "--if-running"])
        .output()
    {
        assert!(
            out.status.success(),
            "ctl quit --if-running failed on isolated bus: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("not running"),
            "expected 'not running' message, got: {stdout}"
        );
    } else {
        // Fallback when dbus-run-session is unavailable: verify unreachable bus fails cleanly
        // without touching the user's real session D-Bus.
        let out = Command::new(BIN)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/pip-xray-test-bus")
            .args(["ctl", "quit", "--if-running"])
            .output()
            .expect("run ctl quit --if-running with dummy bus");
        assert!(
            !out.status.success(),
            "unreachable bus should report an error instead of masking connection failure"
        );
    }
}

#[test]
fn doctor_json_stdout_is_strictly_valid_json_when_wayland_missing() {
    let out = Command::new(BIN)
        .env("WAYLAND_DISPLAY", "")
        .args(["doctor", "--json"])
        .output()
        .expect("run doctor --json with empty WAYLAND_DISPLAY");
    assert!(
        !out.status.success(),
        "doctor --json must exit non-zero when WAYLAND_DISPLAY is empty"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("doctor --json stdout must be strictly valid JSON with no log pollution ({e}):\n{stdout}")
    });
    assert_eq!(v["ok"].as_bool(), Some(false));
    let checks = v["checks"].as_array().expect("checks must be an array");
    let names: Vec<&str> = checks
        .iter()
        .filter_map(|c| c.get("name").and_then(Value::as_str))
        .collect();
    for expected in ["wayland_session", "zwlr_layer_shell_v1", "wp_viewporter"] {
        assert!(
            names.contains(&expected),
            "doctor --json missing `{expected}` check: {names:?}"
        );
    }
}
