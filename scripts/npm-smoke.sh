#!/usr/bin/env bash
# The npm distribution works (plan C4): packs the `zarpa` package and this
# machine's platform package from the debug binary, installs both from the
# tarballs into an empty folder with no registry access, and checks that
# `npx zarpa --version` prints this crate's version. Linux only.
#
# Set ZARPA_SKIP_NPM=1 to skip it on a machine without node.
set -euo pipefail
export NPM_CONFIG_UPDATE_NOTIFIER=false
cd "$(dirname "$0")/.."

if [ "${ZARPA_SKIP_NPM:-}" = 1 ]; then
  echo "npm-smoke: skipped (ZARPA_SKIP_NPM=1)"
  exit 0
fi
if [ "$(uname -s)" != Linux ]; then
  echo "npm-smoke: skipped (Linux only)"
  exit 0
fi
case "$(uname -m)" in
  x86_64) platform=linux-x64 ;;
  aarch64 | arm64) platform=linux-arm64 ;;
  *) echo "npm-smoke: skipped (no npm package for $(uname -m))"; exit 0 ;;
esac

cargo build --quiet --bin zarpa
target=${CARGO_TARGET_DIR:-target}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# A stripped copy: the debug binary's symbols make packing slow.
cp "$target/debug/zarpa" "$tmp/zarpa"
if command -v strip >/dev/null; then strip "$tmp/zarpa"; fi
scripts/npm-pack.sh "$tmp/pkgs" "$platform=$tmp/zarpa" >/dev/null
mkdir "$tmp/app"
cd "$tmp/app"
echo '{"name": "npm-smoke", "private": true}' >package.json
# The cache is a fresh folder: nothing can come from the registry or a
# cache of an earlier run.
npm install --offline --cache "$tmp/cache" --no-audit --no-fund --loglevel=error \
  "$tmp/pkgs/zarpa-$version.tgz" "$tmp/pkgs/"*"-cli-$platform-$version.tgz" >/dev/null
got=$(npx --offline --cache "$tmp/cache" --no -- zarpa --version)
if [ "$got" != "zarpa $version" ]; then
  echo "npm-smoke: npx zarpa --version printed \"$got\", expected \"zarpa $version\"" >&2
  exit 1
fi
# Exit codes pass through the launcher.
set +e
npx --offline --cache "$tmp/cache" --no -- zarpa validate does-not-exist.json >/dev/null 2>&1
code=$?
set -e
if [ "$code" != 2 ]; then
  echo "npm-smoke: zarpa validate of a missing file exited $code through npx, expected 2" >&2
  exit 1
fi
echo "npm-smoke: npx zarpa --version -> $got"
