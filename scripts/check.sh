#!/usr/bin/env bash
# Every check runs locally (no hosted CI): format, lints, tests.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/mnt/games/zarpa-target-cli}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
