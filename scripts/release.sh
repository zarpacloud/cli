#!/usr/bin/env bash
# Builds a CLI release on this machine (no hosted CI) and never publishes:
# per-platform archives, their SHA-256 checksums, and the npm packages of
# `npx @zarpa/cli`. Publishing is left to the owner (the commands are printed).
#
#   scripts/release.sh [--builder cargo|zigbuild|cross] [--out DIR]
#                      [--targets "TRIPLE ..."] [--allow-dirty]
#                      [--publish-dry-run]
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
#   SHA256SUMS.minisig               its signature, when ZARPA_MINISIGN_KEY names
#                                    the owner's minisign secret key file (else
#                                    the command to sign is printed)
#   npm/*.tgz, npm/SHA256SUMS        the `zarpa` package and one per platform
#
# --publish-dry-run also runs `npm publish --dry-run` on every package
# (nothing is uploaded) and checks that each lists only its intended files.
#
# Musl builds are checked to be static (ldd) when ldd is available.
set -euo pipefail
cd "$(dirname "$0")/.."

builder=cargo
out=
targets="x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin x86_64-pc-windows-gnu"
allow_dirty=0
publish_dry_run=0
while [ $# -gt 0 ]; do
  case "$1" in
    --builder) builder=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --targets) targets=$2; shift 2 ;;
    --allow-dirty) allow_dirty=1; shift ;;
    --publish-dry-run) publish_dry_run=1; shift ;;
    -h | --help) sed -n '2,32p' "$0"; exit 0 ;;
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
  # A musl binary must not need a C library at run time (the credential
  # store talks D-Bus in pure Rust).
  case "$t" in
    *-linux-musl)
      if command -v ldd >/dev/null; then
        linked=$(ldd "$bin" 2>&1 || true)
        case "$linked" in
          *"not a dynamic executable"* | *"statically linked"*) echo "release: $t is static" ;;
          *) echo "release: $bin is dynamically linked:" >&2; echo "$linked" >&2; exit 1 ;;
        esac
      fi
      ;;
  esac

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
if [ -n "${ZARPA_MINISIGN_KEY:-}" ]; then
  command -v minisign >/dev/null || { echo "release: ZARPA_MINISIGN_KEY is set but minisign is not installed" >&2; exit 1; }
  # The public key people verify with is pinned in the repository (and on
  # the website), never shipped with the release: it must exist first.
  [ -f minisign.pub ] || { echo "release: commit the release public key as minisign.pub before signing" >&2; exit 1; }
  # minisign asks for the key's password on the terminal; it is never an argument.
  minisign -S -s "$ZARPA_MINISIGN_KEY" -m "$out/SHA256SUMS" -x "$out/SHA256SUMS.minisig" \
    -t "zarpa $version SHA256SUMS"
  # The signature must verify with the pinned key (the right secret key was used).
  minisign -Vm "$out/SHA256SUMS" -x "$out/SHA256SUMS.minisig" -p minisign.pub >/dev/null \
    || { echo "release: SHA256SUMS.minisig does not verify with minisign.pub" >&2; exit 1; }
fi
rm -rf "$out/npm"
scripts/npm-pack.sh "$out/npm" "${pairs[@]}" >/dev/null
(cd "$out/npm" && sha256 ./*.tgz >SHA256SUMS)

if [ "$publish_dry_run" = 1 ]; then
  for f in "$out"/npm/*.tgz; do
    listing=$(npm publish --dry-run --access public "$f" 2>&1) || { echo "$listing" >&2; exit 1; }
    # Every file is under bin/ or is package.json, README.md or LICENSE.
    files=$(echo "$listing" | sed -n 's/^npm notice [0-9.]*[kMG]*B *//p')
    extra=$(echo "$files" | grep -vE '^(bin/|package\.json$|README\.md$|LICENSE$)' || true)
    [ -z "$extra" ] || { echo "release: $(basename "$f") would publish unexpected files:" >&2; echo "$extra" >&2; exit 1; }
    echo "release: npm publish --dry-run $(basename "$f"): $(echo "$files" | grep -c .) files ok"
  done
fi

echo
echo "release: $version built in $out (nothing was published)"
cat "$out/SHA256SUMS"
if [ ! -f minisign.pub ]; then
  echo "The release public key is not pinned yet: commit it as minisign.pub (and publish it on the website)."
fi
if [ ! -f "$out/SHA256SUMS.minisig" ]; then
  echo "Sign the checksums before the GitHub release (the owner's key):"
  echo "  minisign -S -s <secret key file> -m $out/SHA256SUMS -x $out/SHA256SUMS.minisig -t \"zarpa $version SHA256SUMS\""
fi
echo
echo "To publish (by hand, after checking the archives; order matters):"
echo "  1. @zarpa/sdk first (templates depend on it): in the SDK checkout, npm publish --access public"
echo "  2. every platform package of the CLI:"
for f in "$out"/npm/*.tgz; do
  case "$(basename "$f")" in zarpa-"$version".tgz) ;; *) echo "       npm publish --access public $f" ;; esac
done
echo "  3. the launcher last (it names the platform packages):"
echo "       npm publish --access public $out/npm/zarpa-cli-$version.tgz"
echo "  4. GitHub release: SHA256SUMS, SHA256SUMS.minisig and ${archives[*]} from $out"
echo "  5. git tag -s v$version, then push the tag once the owner approves"
