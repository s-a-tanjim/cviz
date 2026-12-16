#!/usr/bin/env bash
# Package a native release build into dist/ and smoke-test the unpacked archive:
# a .tar.gz for Linux and macOS, a .zip for Windows (run from Git Bash there).
# Usage: bash scripts/package-release.sh RUST_TARGET
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
target="${1:?Usage: bash scripts/package-release.sh RUST_TARGET}"

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
# Windows has no python3 (only a Microsoft Store stub), just python.
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) py=python ;; *) py=python3 ;; esac
case "$target" in
  *-windows-*) exe=.exe ext=zip ;;
  *) exe='' ext=tar.gz ;;
esac

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1 | tr -d '\r')"
binary="target/${target}/release/cviz${exe}"
test -x "$binary" || { echo "missing $binary; run cargo build --release --target $target" >&2; exit 1; }
test "$("$binary" --version)" = "cviz ${version}"

stem="cviz-${target}"
archive="${stem}.${ext}"
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/$stem" dist
cp "$binary" "$stage/$stem/cviz${exe}"
chmod 755 "$stage/$stem/cviz${exe}"
cp README.md "$stage/$stem/"
for f in LICENSE LICENSE.*; do [[ -f "$f" ]] && cp "$f" "$stage/$stem/"; done
{
  printf 'Package: cviz\nVersion: %s\nTarget: %s\nCommit: %s\n' "$version" "$target" "${GITHUB_SHA:-local-build}"
  rustc --version
} > "$stage/$stem/BUILD-INFO.txt"

rm -f "dist/${archive}"
if [[ "$ext" == zip ]]; then
  # zipfile stores the directory under its base name: cviz-<target>/cviz.exe
  "$py" -m zipfile -c "dist/${archive}" "$stage/$stem"
else
  tar -czf "dist/${archive}" -C "$stage" "$stem"
fi
(cd dist && sha256 "${archive}" > "${archive}.sha256" && sha256 -c "${archive}.sha256")

# Test exactly what users download: permissions, linking, and a real render.
mkdir "$stage/unpacked"
if [[ "$ext" == zip ]]; then
  "$py" -m zipfile -e "dist/${archive}" "$stage/unpacked"
else
  tar -xzf "dist/${archive}" -C "$stage/unpacked"
fi
unpacked="$stage/unpacked/$stem/cviz${exe}"
if [[ "$ext" == zip ]]; then
  # A zip keeps no Unix permissions, and Windows needs none to run the .exe.
  test -f "$unpacked" && chmod +x "$unpacked"
else
  test -x "$unpacked"
fi
test "$("$unpacked" --version)" = "cviz ${version}"
"$unpacked" summary --demo --no-color </dev/null | grep -q 'CVIZ'
"$unpacked" lint --demo --json </dev/null | "$py" -c 'import json,sys; json.load(sys.stdin)'
echo "Verified release archive: dist/${archive}"
