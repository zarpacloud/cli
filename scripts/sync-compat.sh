#!/usr/bin/env bash
# Copies the engine's compatibility matrix golden (contracts/compat.json,
# written by the engine's `compat_matrix` test from its router) into the
# CLI: the embedded offline fallback and the test fixture that pins it.
# Usage: scripts/sync-compat.sh <path to a zarpa-engine checkout>
set -euo pipefail
cd "$(dirname "$0")/.."
engine="${1:?usage: scripts/sync-compat.sh <zarpa-engine checkout>}"
src="$engine/contracts/compat.json"
[ -f "$src" ] || { echo "no $src" >&2; exit 1; }
cp "$src" src/compat/compat.json
cp "$src" tests/fixtures/engine/compat.json
echo "compat.json synced from $(git -C "$engine" rev-parse --short HEAD 2>/dev/null || echo "$engine")"
