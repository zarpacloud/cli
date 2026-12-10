#!/usr/bin/env bash
# Builds the npm packages of the CLI from binaries that already exist, and
# packs them as .tgz files. It never publishes anything.
#
#   scripts/npm-pack.sh <out-dir> <platform>=<binary> [<platform>=<binary> ...]
#
# Platforms: linux-x64 linux-arm64 darwin-x64 darwin-arm64 win32-x64
# (node's process.platform-process.arch).
#
# Output in <out-dir>: zarpa-<version>.tgz (the `zarpa` package: a small
# launcher whose optionalDependencies name every platform package) and
# <scope>-cli-<platform>-<version>.tgz per binary given. npm installs only
# the platform package that matches os and cpu; nothing runs at install.
#
# ZARPA_NPM_SCOPE (default @zarpa) names the scope of the platform
# packages; the owner must hold that scope on npm before publishing.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ $# -lt 2 ]; then
  sed -n '2,16p' "$0" >&2
  exit 2
fi
command -v node >/dev/null && command -v npm >/dev/null || {
  echo "npm-pack: node and npm are required" >&2
  exit 1
}

out=$1
shift
scope=${ZARPA_NPM_SCOPE:-@zarpa}
case "$scope" in
  @[a-z0-9]*) ;;
  *) echo "npm-pack: ZARPA_NPM_SCOPE must look like @name" >&2; exit 2 ;;
esac
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
[ -n "$version" ] || { echo "npm-pack: no version in Cargo.toml" >&2; exit 1; }
all_platforms="linux-x64 linux-arm64 darwin-x64 darwin-arm64 win32-x64"

mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# One platform package per binary.
for pair in "$@"; do
  platform=${pair%%=*}
  binary=${pair#*=}
  case " $all_platforms " in
    *" $platform "*) ;;
    *) echo "npm-pack: unknown platform $platform (known: $all_platforms)" >&2; exit 2 ;;
  esac
  [ -f "$binary" ] || { echo "npm-pack: $binary does not exist" >&2; exit 1; }
  os=${platform%-*}
  cpu=${platform#*-}
  exe=zarpa
  [ "$os" = win32 ] && exe=zarpa.exe
  dir="$work/$platform"
  mkdir -p "$dir/bin"
  cp "$binary" "$dir/bin/$exe"
  chmod 755 "$dir/bin/$exe"
  cp LICENSE "$dir/"
  NAME="$scope/cli-$platform" VERSION="$version" OS="$os" CPU="$cpu" node -e '
    const e = process.env;
    const pkg = {
      name: e.NAME, version: e.VERSION,
      description: `The zarpa CLI binary for ${e.OS}-${e.CPU} (installed by the zarpa package).`,
      homepage: "https://github.com/zarpacloud/cli#readme",
      license: "MIT", repository: "github:zarpacloud/cli",
      os: [e.OS], cpu: [e.CPU], files: ["bin/"], preferUnplugged: true,
      publishConfig: { access: "public" },
    };
    process.stdout.write(JSON.stringify(pkg, null, 2) + "\n");
  ' >"$dir/package.json"
  (cd "$dir" && npm pack --silent --pack-destination "$out" >/dev/null)
done

# The launcher package (`@zarpa/cli`), with every platform as optional.
main="$work/zarpa"
mkdir -p "$main/bin"
cp npm/bin/zarpa.js "$main/bin/zarpa.js"
chmod 755 "$main/bin/zarpa.js"
cp LICENSE README.md "$main/"
SCOPE="$scope" VERSION="$version" PLATFORMS="$all_platforms" node -e '
  const e = process.env;
  const fs = require("node:fs");
  const map = {};
  for (const p of e.PLATFORMS.split(" ")) map[p] = `${e.SCOPE}/cli-${p}`;
  fs.writeFileSync(process.argv[1] + "/bin/platforms.json", JSON.stringify(map, null, 2) + "\n");
  const optional = {};
  for (const name of Object.values(map)) optional[name] = e.VERSION;
  // npm/package.json holds the metadata; the version and the platform
  // packages are filled in here.
  const pkg = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
  // npm refused the bare name `zarpa`: the launcher is `<scope>/cli`; its command stays `zarpa`.
  pkg.name = `${e.SCOPE}/cli`;
  pkg.version = e.VERSION;
  pkg.optionalDependencies = optional;
  fs.writeFileSync(process.argv[1] + "/package.json", JSON.stringify(pkg, null, 2) + "\n");
' "$main" npm/package.json
(cd "$main" && npm pack --silent --pack-destination "$out" >/dev/null)
ls "$out"/*.tgz
