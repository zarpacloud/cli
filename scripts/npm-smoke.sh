#!/usr/bin/env bash
# The npm distribution works: installs the `zarpa` package and this
# machine's platform package from tarballs into an empty folder with no
# registry access, then runs through npx:
#   zarpa --version, an exit code passing through the launcher,
#   zarpa login --help, zarpa link --dry-run --json on a small Vite folder
#   (no login needed; nothing written), and zarpa agents install --dir <tmp>.
# Linux only.
#
#   scripts/npm-smoke.sh              packs from the debug binary first
#   scripts/npm-smoke.sh <npm dir>    uses the tarballs of a release
#                                     (scripts/release.sh --out <dir>: <dir>/npm)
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

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

if [ $# -ge 1 ]; then
  pkgs=$(cd "$1" && pwd)
else
  cargo build --quiet --bin zarpa
  target=${CARGO_TARGET_DIR:-target}
  # A stripped copy: the debug binary's symbols make packing slow.
  cp "$target/debug/zarpa" "$tmp/zarpa"
  if command -v strip >/dev/null; then strip "$tmp/zarpa"; fi
  scripts/npm-pack.sh "$tmp/pkgs" "$platform=$tmp/zarpa" >/dev/null
  pkgs=$tmp/pkgs
fi
main_tgz="$pkgs/zarpa-cli-$version.tgz"
platform_tgz=$(ls "$pkgs/"*"-cli-$platform-$version.tgz")
[ -f "$main_tgz" ] || { echo "npm-smoke: $main_tgz is missing" >&2; exit 1; }

mkdir "$tmp/app"
cd "$tmp/app"
echo '{"name": "npm-smoke", "private": true}' >package.json
# The cache is a fresh folder: nothing can come from the registry or a
# cache of an earlier run.
npm install --offline --cache "$tmp/cache" --no-audit --no-fund --loglevel=error "$main_tgz" "$platform_tgz" >/dev/null
# No login, token or user config of this machine reaches the smoke run.
z() {
  env -u ZARPA_TOKEN -u ZARPA_ENDPOINT HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" \
    npx --offline --cache "$tmp/cache" --prefix "$tmp/app" --no -- zarpa "$@"
}
fail() { echo "npm-smoke: $*" >&2; exit 1; }

got=$(z --version)
[ "$got" = "zarpa $version" ] || fail "npx @zarpa/cli --version printed \"$got\", expected \"zarpa $version\""

# Exit codes pass through the launcher.
set +e
z validate does-not-exist.json >/dev/null 2>&1
code=$?
set -e
[ "$code" = 2 ] || fail "zarpa validate of a missing file exited $code through npx, expected 2"

z login --help | grep -q "approve this computer" || fail "zarpa login --help does not describe the browser approval"

# link --dry-run --json on a small Vite folder: detects it, writes nothing.
site="$tmp/site"
mkdir -p "$site/src"
echo '{"name": "smoke-site", "private": true, "scripts": {"build": "vite build"}, "devDependencies": {"vite": "7.2.6"}}' >"$site/package.json"
echo '<!doctype html><div id="app"></div><script type="module" src="/src/main.js"></script>' >"$site/index.html"
echo 'document.querySelector("#app").textContent = "hi";' >"$site/src/main.js"
before=$(cd "$site" && find . | sort)
plan=$(z link "$site" --dry-run --json)
echo "$plan" | node -e '
  const p = JSON.parse(require("fs").readFileSync(0, "utf8"));
  if (!p.dryRun || p.detection?.plan?.framework !== "vite") { console.error("unexpected link plan"); process.exit(1); }
' || fail "zarpa link --dry-run --json did not detect the Vite folder: $plan"
[ "$(cd "$site" && find . | sort)" = "$before" ] || fail "zarpa link --dry-run wrote files"

# agents install writes the skills and the MCP entry, without a token.
agents="$tmp/agents"
mkdir "$agents"
z agents install --all --yes --dir "$agents" >/dev/null
for f in .claude/skills/zarpa/SKILL.md .agents/skills/zarpa-deploy/SKILL.md AGENTS.md .cursor/rules/zarpa.mdc .mcp.json; do
  [ -f "$agents/$f" ] || fail "zarpa agents install did not write $f"
done
if grep -rqE 'zat_[a-z0-9]{20,}|zk_[A-Za-z0-9]{20,}' "$agents"; then fail "zarpa agents install wrote something like a token"; fi
second=$(z agents install --all --yes --dir "$agents")
echo "$second" | grep -q "nothing to change" || fail "a second zarpa agents install changed files"

echo "npm-smoke: npx @zarpa/cli --version -> $got; login --help, link --dry-run --json, agents install ok"
