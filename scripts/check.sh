#!/usr/bin/env bash
# Every check runs locally (no hosted CI): format, lints, tests, and the
# npm package (`npx @zarpa/cli --version` from the packed tarballs, Linux).
# CARGO_TARGET_DIR and CARGO_BUILD_JOBS are honored when set.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
scripts/npm-smoke.sh
