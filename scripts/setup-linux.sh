#!/usr/bin/env bash
# Installs what building RapidLocate on Linux needs, with the distribution's package manager:
# the WebKitGTK/GTK 3 development files for the desktop app, and – unless --no-runtime – the
# optional helpers for HEIC previews (libheif) and writing into image files (ExifTool).
#
# Usage: scripts/setup-linux.sh [options]
#   --tests        also what the tests need: libheif's development files and HEVC encoder,
#                  WebKitWebDriver and Xvfb for the end-to-end test
#   --no-runtime   leave out libheif and ExifTool
#   --dry-run      print the command instead of running it
#   -h, --help     this text
#
# Supported: Debian and Ubuntu (apt), Fedora (dnf), Arch (pacman). Node.js and Rust are not
# installed here: take Node.js from nodejs.org or your version manager (version in .nvmrc) and
# rustup from https://rustup.rs, which then installs the Rust version of rust-toolchain.toml.
set -euo pipefail

TESTS=0
RUNTIME=1
DRY=0

while [ $# -gt 0 ]; do
  case "$1" in
    --tests) TESTS=1 ;;
    --no-runtime) RUNTIME=0 ;;
    --dry-run) DRY=1 ;;
    -h | --help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "✗ unknown option $1 (see --help)" >&2; exit 1 ;;
  esac
  shift
done

[ "$(uname -s)" = Linux ] || { echo "✗ this script is for Linux" >&2; exit 1; }
# shellcheck disable=SC1091 # provided by the system
[ -r /etc/os-release ] && . /etc/os-release
family="${ID:-unknown} ${ID_LIKE:-}"

case "$family" in
  *debian* | *ubuntu*)
    install=(apt-get install -y --no-install-recommends)
    update=(apt-get update)
    build=(build-essential curl file pkg-config libwebkit2gtk-4.1-dev libsoup-3.0-dev librsvg2-dev)
    runtime=(libheif1 libheif-plugin-libde265 libimage-exiftool-perl)
    tests=(libheif-dev libheif-plugin-x265 webkit2gtk-driver xvfb)
    ;;
  *fedora* | *rhel*)
    install=(dnf install -y)
    update=()
    build=(gcc gcc-c++ make curl file pkgconf-pkg-config webkit2gtk4.1-devel libsoup3-devel librsvg2-devel)
    # HEVC decoding for libheif comes from RPM Fusion (libheif-freeworld) on Fedora.
    runtime=(libheif perl-Image-ExifTool)
    tests=(libheif-devel xorg-x11-server-Xvfb)
    ;;
  *arch*)
    # Full upgrade (-Syu) avoids partial upgrades, which are unsupported on Arch Linux.
    install=(pacman -Syu --needed --noconfirm)
    update=()
    build=(base-devel curl file pkgconf webkit2gtk-4.1 libsoup3 librsvg)
    runtime=(libheif perl-image-exiftool)
    tests=(xorg-server-xvfb)
    ;;
  *)
    echo "✗ ${PRETTY_NAME:-this distribution} is not known to this script." >&2
    echo "  Install the Tauri prerequisites (https://v2.tauri.app/start/prerequisites/)," >&2
    echo "  and optionally libheif with its libde265 plugin and ExifTool." >&2
    exit 1
    ;;
esac

packages=("${build[@]}")
[ "$RUNTIME" = 1 ] && packages+=("${runtime[@]}")
[ "$TESTS" = 1 ] && packages+=("${tests[@]}")

sudo=()
[ "$(id -u)" -ne 0 ] && sudo=(sudo)

run() {
  echo "+ $*"
  [ "$DRY" = 1 ] || "$@"
}

echo "Installing for ${PRETTY_NAME:-$ID}: ${packages[*]}"
[ "${#update[@]}" -gt 0 ] && run "${sudo[@]}" "${update[@]}"
run "${sudo[@]}" "${install[@]}" "${packages[@]}"

command -v node >/dev/null || echo "! Node.js is still missing (version $(cat "$(dirname "$0")/../.nvmrc" 2>/dev/null || echo 22))."
command -v cargo >/dev/null || echo "! Rust is still missing: install rustup from https://rustup.rs."
echo "✓ Done. Build with scripts/build.sh."
