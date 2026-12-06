#!/usr/bin/env bash
# Package a native release build into dist/ and smoke-test the unpacked archive.
# Usage: bash scripts/package-release.sh RUST_TARGET
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
target="${1:?Usage: bash scripts/package-release.sh RUST_TARGET}"

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
binary="target/${target}/release/cviz"
test -x "$binary" || { echo "missing $binary; run cargo build --release --target $target" >&2; exit 1; }
test "$("$binary" --version)" = "cviz ${version}"

stem="cviz-${target}"
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/$stem" dist
cp "$binary" "$stage/$stem/cviz"
chmod 755 "$stage/$stem/cviz"
cp README.md "$stage/$stem/"
for f in LICENSE LICENSE.*; do [[ -f "$f" ]] && cp "$f" "$stage/$stem/"; done
{
  printf 'Package: cviz\nVersion: %s\nTarget: %s\nCommit: %s\n' "$version" "$target" "${GITHUB_SHA:-local-build}"
  rustc --version
} > "$stage/$stem/BUILD-INFO.txt"

tar -czf "dist/${stem}.tar.gz" -C "$stage" "$stem"
(cd dist && sha256 "${stem}.tar.gz" > "${stem}.tar.gz.sha256" && sha256 -c "${stem}.tar.gz.sha256")

# Test exactly what users download: permissions, linking, and a real render.
mkdir "$stage/unpacked"
tar -xzf "dist/${stem}.tar.gz" -C "$stage/unpacked"
unpacked="$stage/unpacked/$stem/cviz"
test -x "$unpacked"
test "$("$unpacked" --version)" = "cviz ${version}"
"$unpacked" summary --demo --no-color </dev/null | grep -q 'CVIZ'
"$unpacked" lint --demo --json </dev/null | python3 -c 'import json,sys; json.load(sys.stdin)'
echo "Verified release archive: dist/${stem}.tar.gz"
