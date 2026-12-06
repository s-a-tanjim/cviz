#!/usr/bin/env bash
# End-to-end test of install.sh against the archive in dist/, before it is
# published: upgrades an older cviz in place, then checks a repeat run is a no-op.
# Usage: bash scripts/test-install.sh RUST_TARGET
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
target="${1:?Usage: bash scripts/test-install.sh RUST_TARGET}"
root="$(pwd)"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
test -f "dist/cviz-${target}.tar.gz" || { echo "run scripts/package-release.sh first" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/fakebin" "$work/home" "$work/opt/bin"

# Fake curl: serve release assets from dist/ instead of GitHub.
cat > "$work/fakebin/curl" <<SH
#!/bin/sh
out=""; url=""
while [ \$# -gt 0 ]; do
  case "\$1" in -o) out="\$2"; shift 2 ;; -*) shift ;; *) url="\$1"; shift ;; esac
done
cp "$root/dist/\${url##*/}" "\$out"
SH
chmod +x "$work/fakebin/curl"

# An older cviz outside the default directory must be updated where it lives.
printf '#!/bin/sh\necho "cviz 0.0.0"\n' > "$work/opt/bin/cviz"
chmod +x "$work/opt/bin/cviz"

run() { env -i HOME="$work/home" PATH="$work/fakebin:$work/opt/bin:/usr/bin:/bin:/usr/sbin:/sbin" sh install.sh --version "v${version}" "$@"; }

echo "--- upgrade"
run | tee "$work/out1"
grep -qF "updating cviz v0.0.0 -> v${version}" "$work/out1"
test "$("$work/opt/bin/cviz" --version)" = "cviz ${version}"
test ! -e "$work/home/.local/bin/cviz"

echo "--- repeat run"
run | tee "$work/out2"
grep -qF 'already up to date' "$work/out2"

echo "--- installed binary works"
"$work/opt/bin/cviz" summary --demo --no-color </dev/null | grep -q 'CVIZ'

echo "--- uninstall"
run --uninstall
test ! -e "$work/opt/bin/cviz"
echo "install.sh upgrade test passed"
