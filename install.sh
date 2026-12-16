#!/bin/sh
# cviz installer / updater for Linux and macOS (Windows: install.ps1)
#
#   curl -fsSL https://raw.githubusercontent.com/s-a-tanjim/cviz/main/install.sh | sh
#
# Installs cviz if it is missing; otherwise updates the existing cviz on your
# PATH in place (wherever it lives). Options (pass after `sh -s --`):
#   --version <tag>   install a specific release, e.g. v0.2.0 (default: latest)
#   --dir <path>      install directory (default: $CVIZ_INSTALL_DIR, the directory
#                     of an existing cviz on PATH, or ~/.local/bin)
#   --force           reinstall even if the requested version is already installed
#   --uninstall       remove cviz from the install directory
#
# Environment: CVIZ_VERSION, CVIZ_INSTALL_DIR

set -eu

REPO="s-a-tanjim/cviz"
BIN="cviz"

say() { printf 'cviz-install: %s\n' "$*"; }
err() { printf 'cviz-install: error: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

download() { # url dest
    if has curl; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif has wget; then
        wget -q -O "$2" "$1"
    else
        err "need curl or wget"
    fi
}

latest_tag() {
    # Follow the /releases/latest redirect instead of the API (no rate limit).
    url="https://github.com/${REPO}/releases/latest"
    if has curl; then
        final=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$url") ||
            err "cannot reach $url (is the repo public?)"
    else
        final=$(wget -q -S --spider "$url" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -1 | tr -d '\r')
    fi
    tag=${final##*/}
    case "$tag" in
        v*) printf '%s\n' "$tag" ;;
        *) err "could not determine latest release (is one published?)" ;;
    esac
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Linux) os_part="unknown-linux-musl" ;;
        Darwin)
            os_part="apple-darwin"
            # Prefer native arm64 even when this shell runs under Rosetta.
            if [ "$arch" = "x86_64" ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = "1" ]; then
                arch="arm64"
            fi
            ;;
        MINGW* | MSYS* | CYGWIN*)
            err "on Windows, run this in PowerShell instead: irm https://raw.githubusercontent.com/${REPO}/main/install.ps1 | iex" ;;
        *) err "unsupported OS: $os (build from source: cargo install --git https://github.com/${REPO})" ;;
    esac
    case "$arch" in
        x86_64 | amd64) arch_part="x86_64" ;;
        aarch64 | arm64) arch_part="aarch64" ;;
        *) err "unsupported architecture: $arch" ;;
    esac
    printf '%s-%s\n' "$arch_part" "$os_part"
}

verify_sha256() { # file checksum-file
    expected=$(cut -d ' ' -f 1 < "$2")
    if has sha256sum; then
        actual=$(sha256sum "$1" | cut -d ' ' -f 1)
    elif has shasum; then
        actual=$(shasum -a 256 "$1" | cut -d ' ' -f 1)
    else
        say "warning: no sha256sum/shasum found, skipping checksum verification"
        return 0
    fi
    [ "$expected" = "$actual" ] || err "checksum mismatch for $(basename "$1")"
}

version_gt() { # a b: true if numeric core of a > b (vX.Y.Z[-pre])
    awk -v a="${1#v}" -v b="${2#v}" 'BEGIN {
        split(a, x, /[.+-]/); split(b, y, /[.+-]/)
        for (i = 1; i <= 3; i++) if (x[i] + 0 != y[i] + 0) exit !(x[i] + 0 > y[i] + 0)
        exit 1
    }'
}

main() {
    version="${CVIZ_VERSION:-latest}"
    dir="${CVIZ_INSTALL_DIR:-}"
    force=0
    uninstall=0

    while [ $# -gt 0 ]; do
        case "$1" in
            --version) [ $# -ge 2 ] || err "--version needs a value"; version="$2"; shift 2 ;;
            --dir) [ $# -ge 2 ] || err "--dir needs a value"; dir="$2"; shift 2 ;;
            --force) force=1; shift ;;
            --uninstall) uninstall=1; shift ;;
            -h | --help) sed -n '2,15p' "$0" 2>/dev/null || true; exit 0 ;;
            *) err "unknown option: $1" ;;
        esac
    done

    # No explicit directory: reuse an existing install so updates replace it
    # instead of leaving a second, shadowed copy behind.
    if [ -z "$dir" ]; then
        existing=$(command -v "$BIN" 2>/dev/null || true)
        case "$existing" in
            /*) dir=$(dirname "$existing") ;;
            *) dir="$HOME/.local/bin" ;;
        esac
    fi
    dest="${dir}/${BIN}"

    # Use sudo only when the target directory is not writable by us.
    SUDO=""
    probe="$dir"
    while [ ! -d "$probe" ]; do probe=$(dirname "$probe"); done
    if [ ! -w "$probe" ]; then
        has sudo || err "$dir is not writable and sudo is unavailable (try --dir)"
        SUDO="sudo"
        say "$dir is not writable, using sudo"
    fi

    if [ "$uninstall" -eq 1 ]; then
        if [ -e "$dest" ]; then
            $SUDO rm -f "$dest"
            say "removed $dest"
        else
            say "nothing to remove at $dest"
        fi
        exit 0
    fi

    pinned=1
    if [ "$version" = "latest" ]; then
        version=$(latest_tag)
        pinned=0
    fi
    case "$version" in v*) ;; *) version="v${version}" ;; esac

    if [ "$force" -eq 0 ] && [ -x "$dest" ]; then
        current="v$("$dest" --version 2>/dev/null | awk '{print $2}')"
        if [ "$current" = "$version" ]; then
            say "cviz $version is already up to date at $dest"
            exit 0
        fi
        # Following "latest" never downgrades a newer build (e.g. from source).
        if [ "$pinned" -eq 0 ] && version_gt "$current" "$version"; then
            say "installed cviz $current is newer than the latest release $version; leaving it (use --version to change)"
            exit 0
        fi
        say "updating cviz $current -> $version at $dest"
        action="updated"
    elif [ -x "$dest" ]; then
        say "reinstalling cviz $version at $dest"
        action="reinstalled"
    else
        say "installing cviz $version to $dest"
        action="installed"
    fi

    target=$(detect_target)
    asset="${BIN}-${target}.tar.gz"
    base="https://github.com/${REPO}/releases/download/${version}"

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT INT TERM

    say "downloading $asset"
    download "${base}/${asset}" "${tmp}/${asset}" || err "download failed: ${base}/${asset}"
    download "${base}/${asset}.sha256" "${tmp}/${asset}.sha256" || err "checksum download failed"
    verify_sha256 "${tmp}/${asset}" "${tmp}/${asset}.sha256"

    tar -xzf "${tmp}/${asset}" -C "$tmp"
    new_bin="${tmp}/${BIN}-${target}/${BIN}"
    [ -x "$new_bin" ] || err "archive is missing the ${BIN} binary"
    got=$("$new_bin" --version 2>/dev/null || true)
    [ "$got" = "${BIN} ${version#v}" ] || err "downloaded binary reports '${got}', expected '${BIN} ${version#v}'"
    $SUDO mkdir -p "$dir"
    # Install via temp file + mv so a running cviz is replaced atomically.
    $SUDO cp "$new_bin" "${dest}.new"
    $SUDO chmod 755 "${dest}.new"
    $SUDO mv -f "${dest}.new" "$dest"

    say "$action $("$dest" --version) at $dest"

    case ":${PATH}:" in
        *":${dir}:"*) ;;
        *)
            say "note: $dir is not on your PATH. Add this to your shell profile:"
            # shellcheck disable=SC2016 # print a literal $PATH for the user's profile
            printf '\n    export PATH="%s:%s"\n\n' "$dir" '$PATH'
            ;;
    esac
}

main "$@"
