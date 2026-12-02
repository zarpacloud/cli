#!/usr/bin/env bash
# Builds a CLI release on this machine (no hosted CI) and never publishes:
# per-platform archives, their SHA-256 checksums, and the npm packages of
# `npx zarpa`. Publishing is left to the owner (the commands are printed).
#
#   scripts/release.sh [--builder cargo|zigbuild|cross] [--out DIR]
#                      [--targets "TRIPLE ..."] [--allow-dirty]
#
# Default targets (the five npm platforms):
#   x86_64-unknown-linux-musl   linux-x64     (static)
#   aarch64-unknown-linux-musl  linux-arm64   (static)
#   x86_64-apple-darwin         darwin-x64
#   aarch64-apple-darwin        darwin-arm64
#   x86_64-pc-windows-gnu       win32-x64     (x86_64-pc-windows-msvc on Windows)
#
# Builders: `cargo` needs each target installed (rustup target add) with a
# linker for it; `zigbuild` (cargo-zigbuild + zig) cross-compiles all five
# from Linux; `cross` uses containers. CARGO_TARGET_DIR is honored.
#
# Output in DIR (default dist/<version>):
#   zarpa-<version>-<target>.tar.gz (.zip for Windows): zarpa, LICENSE, README.md
#   SHA256SUMS                       checksums of the archives
#   npm/*.tgz, npm/SHA256SUMS        the `zarpa` package and one per platform
set -euo pipefail
cd "$(dirname "$0")/.."

builder=cargo
out=
targets="x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin x86_64-pc-windows-gnu"
allow_dirty=0
while [ $# -gt 0 ]; do
  case "$1" in
    --builder) builder=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --targets) targets=$2; shift 2 ;;
    --allow-dirty) allow_dirty=1; shift ;;
    -h | --help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "release: unknown argument $1" >&2; exit 2 ;;
  esac
done
case "$builder" in
  cargo | zigbuild | cross) ;;
  *) echo "release: --builder is cargo, zigbuild or cross" >&2; exit 2 ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
[ -n "$version" ] || { echo "release: no version in Cargo.toml" >&2; exit 1; }
if [ "$allow_dirty" != 1 ] && [ -n "$(git status --porcelain)" ]; then
  echo "release: the working tree has uncommitted changes; commit them or pass --allow-dirty" >&2
  exit 1
fi
out=${out:-dist/$version}
mkdir -p "$out"
out=$(cd "$out" && pwd)
target_dir=${CARGO_TARGET_DIR:-target}

sha256() {
  if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}

# The npm platform (node's process.platform-process.arch) of a Rust target.
platform_of() {
  case "$1" in
    x86_64-*-linux-*) echo linux-x64 ;;
    aarch64-*-linux-*) echo linux-arm64 ;;
    x86_64-apple-darwin) echo darwin-x64 ;;
    aarch64-apple-darwin) echo darwin-arm64 ;;
    x86_64-pc-windows-*) echo win32-x64 ;;
    *) echo "release: no npm platform for target $1" >&2; return 1 ;;
  esac
}

pairs=()
archives=()
for t in $targets; do
  platform=$(platform_of "$t")
  echo "release: building $t ($platform) with $builder"
  case "$builder" in
    cargo) cargo build --release --locked --target "$t" ;;
    zigbuild) cargo zigbuild --release --locked --target "$t" ;;
    cross) cross build --release --locked --target "$t" ;;
  esac
  exe=zarpa
  case "$t" in *windows*) exe=zarpa.exe ;; esac
  bin="$target_dir/$t/release/$exe"
  [ -f "$bin" ] || { echo "release: $bin was not built" >&2; exit 1; }

  name="zarpa-$version-$t"
  stage=$(mktemp -d)
  mkdir "$stage/$name"
  cp "$bin" "$stage/$name/$exe"
  cp LICENSE README.md "$stage/$name/"
  case "$t" in
    *windows*)
      archive="$name.zip"
      rm -f "$out/$archive"
      (cd "$stage" && zip -qr "$out/$archive" "$name")
      ;;
    *)
      archive="$name.tar.gz"
      tar -C "$stage" -czf "$out/$archive" "$name"
      ;;
  esac
  rm -rf "$stage"
  archives+=("$archive")
  pairs+=("$platform=$bin")
done

(cd "$out" && sha256 "${archives[@]}" >SHA256SUMS)
rm -rf "$out/npm"
scripts/npm-pack.sh "$out/npm" "${pairs[@]}" >/dev/null
(cd "$out/npm" && sha256 ./*.tgz >SHA256SUMS)

echo
echo "release: $version built in $out (nothing was published)"
cat "$out/SHA256SUMS"
echo
echo "To publish (by hand, after checking the archives):"
echo "  - GitHub release: upload SHA256SUMS and ${archives[*]} from $out"
echo "  - npm: publish every platform package first, then zarpa:"
for f in "$out"/npm/*.tgz; do
  case "$(basename "$f")" in zarpa-"$version".tgz) ;; *) echo "      npm publish --access public $f" ;; esac
done
echo "      npm publish --access public $out/npm/zarpa-$version.tgz"
