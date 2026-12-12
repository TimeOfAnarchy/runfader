#!/usr/bin/env bash
# Build the VSIX on Linux to preserve the executable bit in the archive.
set -euo pipefail
cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-gnu
if ! grep -Fxq "host: $target" <<< "$(rustc -vV)"; then
  echo 'Run this script with native x86-64 Linux (glibc) Rust.' >&2
  exit 1
fi
version=$(node -p "require('./extension/package.json').version")
dist=$(realpath -m "${1:-dist}")
mkdir -p "$dist"
vsix="$dist/runfader-linux-x64-$version.vsix"
archive="$dist/runfader-linux-x86_64.tar.gz"
if [[ -e "$vsix" || -e "$archive" ]]; then
  echo 'Output already exists. Pass an empty output directory.' >&2
  exit 1
fi
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
app="$stage/extension"
mkdir -p "$app/bin" "$app/skills/runfader"
cargo build --locked --release
install -m 755 "${CARGO_TARGET_DIR:-target}/release/runfader" "$app/bin/runfader"
cp extension/*.js extension/*.json extension/.vscodeignore README.md LICENSE "$app/"
cp -R extension/media "$app/"
cp skills/runfader/SKILL.md "$app/skills/runfader/"
node scripts/binary-notices.cjs "$target" "$app/notices"
tar -czf "$stage/cli.tar.gz" -C "$app/bin" runfader -C "$app" LICENSE notices
cd "$app"
if [[ -n "${VSCE:-}" ]]; then
  "$VSCE" package --no-dependencies --target linux-x64 --out "$stage/package.vsix"
else
  npx --yes --package @vscode/vsce@4.1.1 -- vsce package --no-dependencies --target linux-x64 --out "$stage/package.vsix"
fi
cp "$stage/package.vsix" "$vsix"
cp "$stage/cli.tar.gz" "$archive"
printf '%s\n' "$vsix" "$archive"
