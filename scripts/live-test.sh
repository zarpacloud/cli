#!/usr/bin/env bash
# Live tests against a throwaway engine dev stack, always torn down.
#
#   scripts/live-test.sh <engine-worktree> [stack-name=cli] [port=8790]
#
# Needs a checkout of the Zarpa engine (its scripts/dev-stack.sh). Brings the
# stack up, runs `cargo test --test live -- --ignored --test-threads=1` with
# the stack's loopback endpoint and agent token, and runs
# `dev-stack.sh down` on exit, whatever happened.
#
# Environment (all optional):
#   CARGO_TARGET_DIR         this crate's build folder
#   ZARPA_ENGINE_TARGET_DIR  the engine's build folder (default <engine>/target)
#   ZARPA_DEVSTACK_ROOT      where dev-stack.sh keeps each stack's state; its
#                            <name>/env file is read here (default: the
#                            engine script's own default)
set -euo pipefail
cd "$(dirname "$0")/.."
ENGINE="${1:?usage: $0 <engine-worktree> [stack-name] [port]}"
NAME="${2:-cli}"
PORT="${3:-8790}"
ENGINE_TARGET="${ZARPA_ENGINE_TARGET_DIR:-$ENGINE/target}"

stack() { (cd "$ENGINE" && CARGO_TARGET_DIR="$ENGINE_TARGET" scripts/dev-stack.sh "$@"); }
down() { stack down "$NAME" || true; }
trap down EXIT

# dev-stack.sh prints "stack <name> is up: source <dir>/env ...": read the
# env file from there, wherever the stack keeps its state.
up_log="$(stack up "$NAME" "$PORT" | tee /dev/stderr)"
env_file="$(printf '%s\n' "$up_log" | sed -n 's/^stack .* is up: source \([^ ]*\/env\).*/\1/p' | tail -n 1)"
[ -n "$env_file" ] && [ -f "$env_file" ] || { echo "live-test: cannot find the stack's env file" >&2; exit 1; }
set -a
# shellcheck disable=SC1090
. "$env_file"
set +a
ZARPA_LIVE_ENDPOINT="$ZARPA_ENDPOINT" ZARPA_LIVE_TOKEN="$ZARPA_TOKEN" \
  cargo test --test live -- --ignored --test-threads=1
