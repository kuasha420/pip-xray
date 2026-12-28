#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Arafat Zahan (@kuasha420)
#
# Automated feedback loop for pip-xray:
#   --offline  cargo test + clippy (-D warnings) + release build + bench --json
#   --live     everything in --offline + doctor --json + ctl probe --json

set -euo pipefail

MODE="${1:---offline}"

if [[ "${MODE}" != "--offline" && "${MODE}" != "--live" ]]; then
    echo "Usage: $0 [--offline|--live]" >&2
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${REPO_ROOT}"

echo "==> [1/4] cargo test --workspace"
cargo test --workspace

echo "==> [2/4] cargo clippy --workspace --all-targets -- -D warnings"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> [3/4] cargo build --release"
cargo build --release

echo "==> [4/4] target/release/pip-xray bench --json"
target/release/pip-xray bench --json

if [[ "${MODE}" == "--live" ]]; then
    echo "==> [live 1/2] target/release/pip-xray doctor --json"
    target/release/pip-xray doctor --json

    echo "==> [live 2/2] target/release/pip-xray ctl probe --json"
    target/release/pip-xray ctl probe --json
fi
