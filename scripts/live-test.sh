#!/usr/bin/env bash
# Live tests against a throwaway engine dev stack, always torn down.
#
#   scripts/live-test.sh <engine-worktree> [stack-name=cli] [port=8790]
#
# Brings the stack up with the engine's scripts/dev-stack.sh, runs
# `cargo test --test live -- --ignored --test-threads=1` with the stack's
# loopback endpoint and agent token, and runs `dev-stack.sh down` on exit,
# whatever happened.
set -euo pipefail
cd "$(dirname "$0")/.."
ENGINE="${1:?usage: $0 <engine-worktree> [stack-name] [port]}"
NAME="${2:-cli}"
PORT="${3:-8790}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/mnt/games/zarpa-target-cli}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"

down() { (cd "$ENGINE" && CARGO_TARGET_DIR=/mnt/games/zarpa-target-tpl scripts/dev-stack.sh down "$NAME") || true; }
trap down EXIT

(cd "$ENGINE" && CARGO_TARGET_DIR=/mnt/games/zarpa-target-tpl scripts/dev-stack.sh up "$NAME" "$PORT")
set -a
# shellcheck disable=SC1090
. "/mnt/games/zarpa-devstack/$NAME/env"
set +a
ZARPA_LIVE_ENDPOINT="$ZARPA_ENDPOINT" ZARPA_LIVE_TOKEN="$ZARPA_TOKEN" \
  cargo test --test live -- --ignored --test-threads=1
