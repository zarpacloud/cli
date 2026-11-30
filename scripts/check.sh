#!/usr/bin/env bash
# Every check runs locally (no hosted CI): format, lints, tests.
# CARGO_TARGET_DIR and CARGO_BUILD_JOBS are honored when set.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
