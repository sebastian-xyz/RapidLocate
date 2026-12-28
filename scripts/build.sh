#!/usr/bin/env bash
# Builds RapidLocate for release on Linux or macOS: the desktop app's packages, the `rapidlocate`
# command line, and a SHA256SUMS file over all of them. The release workflow runs this too.
#
# Usage: scripts/build.sh [options]
#   --app-only            only the desktop app
#   --cli-only            only the command line
#   --bundles LIST        package types, comma-separated, or `none` for executable only
#                         (Linux: default none; packages: deb,appimage
#                          macOS: default dmg; packages: dmg,app)
#   --target TRIPLE       Rust target, e.g. universal-apple-darwin or x86_64-unknown-linux-musl
#                         (the CLI's static Linux build); default: this machine
#   --out DIR             where the results go (default: release/)
#   --install             on Linux, install to ~/.local without asking
#   --no-install          on Linux, skip the local installation prompt
#   --skip-checks         do not check the prerequisites first
#   -h, --help            this text
#
# Prerequisites: Node.js (version in .nvmrc, for the desktop app), rustup (installs the Rust of
# rust-toolchain.toml), and on Linux the packages that scripts/setup-linux.sh installs.
# Dependencies come from the lockfiles only (npm ci, cargo --locked); npm runs no install scripts
# (.npmrc).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

APP=1
CLI=1
BUNDLES=""
TARGET=""
OUT="release"
CHECKS=1
INSTALL="ask"

usage() { sed -n '2,/^set / { /^#/s/^# \{0,1\}//p; }' "$0"; }
fail() {
  echo "✗ $*" >&2
  exit 1
}

desktop_exec_format() {
  local p="${1//%/%%}"
  if [[ "$p" =~ [[:space:]\"\\\`\$] ]]; then
    p="${p//\\/\\\\}"
    p="${p//\"/\\\"}"
    p="${p//\$/\\\$}"
    p="${p//\`/\\\`}"
    printf '"%s"' "$p"
  else
    printf '%s' "$p"
  fi
}

install_local() {
  [ -n "${HOME:-}" ] || fail "HOME is not set; cannot install to ~/.local"
  local bin_dir="$HOME/.local/bin"
  local apps_dir="$HOME/.local/share/applications"
  local icon_dir="$HOME/.local/icons"
  local target_release="$ROOT/target/${TARGET:+$TARGET/}release"

  mkdir -p "$bin_dir"
  echo "→ Installing locally"

  if [ "$APP" = 1 ]; then
    local app_bin="$target_release/rapidlocate-app"
    local icon_src="$ROOT/src-tauri/icons/icon.png"
    local app_dst="$bin_dir/rapidlocate-app"
    local icon_dst="$icon_dir/rapidlocate.png"
    local desktop_dst="$apps_dir/rapidlocate.desktop"

    [ -f "$app_bin" ] || fail "desktop binary not found: $app_bin"
    [ -f "$icon_src" ] || fail "app icon not found: $icon_src"

    mkdir -p "$apps_dir" "$icon_dir"
    install -m 755 "$app_bin" "$app_dst"
    install -m 644 "$icon_src" "$icon_dst"

    local exec_cmd tmp_desktop
    exec_cmd="$(desktop_exec_format "$app_dst")"
    tmp_desktop="$(mktemp "$apps_dir/.rapidlocate.desktop.XXXXXX")"
    cat >"$tmp_desktop" <<EOF
[Desktop Entry]
Type=Application
Name=RapidLocate
Comment=Geotag photos from GPS tracks
Exec=$exec_cmd %F
Icon=$icon_dst
Terminal=false
Categories=Graphics;Photography;
Keywords=geotag;GPS;GPX;track;location;XMP;photo;
StartupWMClass=rapidlocate-app
EOF
    chmod 644 "$tmp_desktop"
    mv -f "$tmp_desktop" "$desktop_dst"

    if command -v update-desktop-database >/dev/null 2>&1; then
      update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
    fi

    echo "  $app_dst"
    echo "  $desktop_dst"
    echo "  $icon_dst"
  fi

  if [ "$CLI" = 1 ]; then
    local cli_bin="$target_release/rapidlocate"
    local cli_dst="$bin_dir/rapidlocate"

    [ -f "$cli_bin" ] || fail "CLI binary not found: $cli_bin"
    install -m 755 "$cli_bin" "$cli_dst"
    echo "  $cli_dst"
  fi

  echo "✓ Installed locally"
  case ":${PATH:-}:" in
    *":$bin_dir:"*) ;;
    *) echo "  Note: $bin_dir is not in your PATH" ;;
  esac
}

while [ $# -gt 0 ]; do
  case "$1" in
    --app-only) CLI=0 ;;
    --cli-only) APP=0 ;;
    --bundles) BUNDLES="${2:?--bundles needs a list}"; shift ;;
    --bundles=*) BUNDLES="${1#*=}" ;;
    --target) TARGET="${2:?--target needs a triple}"; shift ;;
    --target=*) TARGET="${1#*=}" ;;
    --out) OUT="${2:?--out needs a directory}"; shift ;;
    --out=*) OUT="${1#*=}" ;;
    --install) INSTALL="yes" ;;
    --no-install) INSTALL="no" ;;
    --skip-checks) CHECKS=0 ;;
    -h | --help) usage; exit 0 ;;
    *) fail "unknown option $1 (see --help)" ;;
  esac
  shift
done

[ "$APP" = 1 ] || [ "$CLI" = 1 ] || fail "cannot combine --app-only and --cli-only"

if [ -n "$TARGET" ] && ! [[ "$TARGET" =~ ^[A-Za-z0-9_-]+$ ]]; then
  fail "invalid --target: $TARGET"
fi

OS="$(uname -s)"
case "$OS" in
  Linux) BUNDLES="${BUNDLES:-none}" ;;
  Darwin) BUNDLES="${BUNDLES:-dmg}" ;;
  *) fail "this script is for Linux and macOS; on Windows use scripts/build.ps1" ;;
esac

if [ "$TARGET" = universal-apple-darwin ] && [ "$OS" != Darwin ]; then
  fail "--target universal-apple-darwin is only supported on macOS"
fi
if [ "$INSTALL" = yes ] && [ "$OS" != Linux ]; then
  fail "--install is only supported on Linux"
fi

target_args=()
if [ -n "$TARGET" ]; then
  target_args=(--target "$TARGET")
fi

VERSION="$(awk -F'"' '/^\[workspace\.package\]/{in_pkg=1; next} /^\[/{in_pkg=0} in_pkg && /^version = "/{print $2; exit}' Cargo.toml)"
[ -n "$VERSION" ] || fail "could not read version from Cargo.toml"
echo "RapidLocate $VERSION – $OS${TARGET:+ ($TARGET)}"

# ---------------------------------------------------------------------------- prerequisites
if [ "$CHECKS" = 1 ]; then
  if [ "$APP" = 1 ]; then
    want_node="$(tr -d '[:space:]' <.nvmrc)"
    command -v node >/dev/null || fail "Node.js is missing (version $want_node, e.g. from nodejs.org or nvm)"
    have_node="$(node -p 'process.versions.node')"
    if ! node -e '
      const fs = require("node:fs");
      const parse = (v) => {
        const m = v.trim().replace(/^v/, "").match(/^(\d+)(?:\.(\d+))?(?:\.(\d+))?/);
        return m ? [Number(m[1]), Number(m[2] || 0), Number(m[3] || 0)] : null;
      };
      const cmp = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
      const satisfies = (have, clause) => {
        const c = clause.trim();
        if (c.startsWith("^")) {
          const base = parse(c.slice(1));
          return base !== null && have[0] === base[0] && cmp(have, base) >= 0;
        }
        if (c.startsWith(">=")) {
          const base = parse(c.slice(2));
          return base !== null && cmp(have, base) >= 0;
        }
        const base = parse(c);
        return base !== null && cmp(have, base) === 0;
      };
      const have = parse(process.argv[1]);
      const range = JSON.parse(fs.readFileSync("package.json", "utf8")).engines.node;
      const matches = range.split("||").some((clause) => satisfies(have, clause));
      process.exit(have && matches ? 0 : 1);
    ' "$have_node"; then
      engines_node="$(node -p 'JSON.parse(require("node:fs").readFileSync("package.json", "utf8")).engines.node')"
      fail "Node.js matching $engines_node is needed (pinned .nvmrc: $want_node), found v$have_node"
    fi
  fi
  command -v cargo >/dev/null || fail "Rust is missing: install rustup from https://rustup.rs"
  if [ "$APP" = 1 ] && [ "$OS" = Linux ]; then
    command -v pkg-config >/dev/null || fail "pkg-config is missing: run scripts/setup-linux.sh"
    for lib in webkit2gtk-4.1 gtk+-3.0 libsoup-3.0 librsvg-2.0; do
      pkg-config --exists "$lib" || fail "$lib development files are missing: run scripts/setup-linux.sh"
    done
  fi
  if [ "$APP" = 1 ] && [ "$OS" = Darwin ]; then
    xcode-select -p >/dev/null 2>&1 || fail "the Xcode command line tools are missing: xcode-select --install"
  fi
  if [ "$CLI" = 1 ] && [ "$TARGET" = universal-apple-darwin ]; then
    command -v lipo >/dev/null || fail "lipo is missing: xcode-select --install"
  fi
  if [ "$OS" = Linux ] && [[ "$TARGET" == *-musl ]]; then
    command -v musl-gcc >/dev/null || fail "musl-gcc is missing: install musl-tools (e.g. sudo apt-get install musl-tools)"
  fi
  if [ -n "$TARGET" ] && command -v rustup >/dev/null; then
    case "$TARGET" in
      universal-apple-darwin) rustup target add aarch64-apple-darwin x86_64-apple-darwin ;;
      *) rustup target add "$TARGET" ;;
    esac
  fi
fi

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
# Remove prior RapidLocate outputs so stale artifacts do not linger when reusing $OUT.
rm -f \
  "$OUT"/SHA256SUMS \
  "$OUT"/rapidlocate-* \
  "$OUT"/RapidLocate* \
  "$OUT"/*.deb \
  "$OUT"/*.AppImage \
  "$OUT"/*.dmg
built=() # file names in $OUT made by this run; SHA256SUMS covers exactly these
ARCH="$(uname -m)"
[ "$ARCH" = arm64 ] && ARCH=aarch64

# ---------------------------------------------------------------------------- desktop app
if [ "$APP" = 1 ]; then
  echo "→ npm ci"
  npm ci --no-audit --no-fund
  if [ "$BUNDLES" = none ]; then
    echo "→ tauri build (executable only)"
    npx tauri build --no-bundle ${target_args[@]+"${target_args[@]}"} -- --locked
    app_bin="target/${TARGET:+$TARGET/}release/rapidlocate-app"
    [ -f "$app_bin" ] || fail "tauri build produced no executable at $app_bin"
    triple="${TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
    [ -n "$triple" ] || fail "could not determine Rust host triple"
    cp "$app_bin" "$OUT/rapidlocate-app-$VERSION-$triple"
    built+=("rapidlocate-app-$VERSION-$triple")
  else
    # linuxdeploy's own strip fails on libraries of current distributions (".relr.dyn"); the
    # binary is stripped by Cargo already (profile.release).
    export NO_STRIP="${NO_STRIP:-true}"
    bundle_dir="target/${TARGET:+$TARGET/}release/bundle"
    # Packages of an earlier build must not slip into this one.
    rm -rf "$bundle_dir"
    echo "→ tauri build ($BUNDLES)"
    npx tauri build --bundles "$BUNDLES" ${target_args[@]+"${target_args[@]}"} -- --locked
    for file in "$bundle_dir"/deb/*.deb "$bundle_dir"/appimage/*.AppImage "$bundle_dir"/dmg/*.dmg; do
      [ -f "$file" ] || continue
      cp "$file" "$OUT/"
      built+=("$(basename "$file")")
    done
    if [ "$OS" = Darwin ] && [[ ",$BUNDLES," == *,app,* ]]; then
      [ -d "$bundle_dir/macos/RapidLocate.app" ] || fail "expected $bundle_dir/macos/RapidLocate.app"
      zip_name="RapidLocate_${VERSION}_${TARGET:-$ARCH}.app.zip"
      (cd "$bundle_dir/macos" && ditto -c -k --keepParent RapidLocate.app "$OUT/$zip_name")
      built+=("$zip_name")
    fi
    [ "${#built[@]}" -gt 0 ] || fail "tauri build produced no package in $bundle_dir"
  fi
fi

# ---------------------------------------------------------------------------- command line
if [ "$CLI" = 1 ]; then
  echo "→ cargo build rapidlocate-cli"
  if [ "$TARGET" = universal-apple-darwin ]; then
    for t in aarch64-apple-darwin x86_64-apple-darwin; do
      cargo build --release --locked -p rapidlocate-cli --target "$t"
    done
    lipo -create -output "$OUT/rapidlocate-$VERSION-universal-apple-darwin" \
      target/aarch64-apple-darwin/release/rapidlocate target/x86_64-apple-darwin/release/rapidlocate
    built+=("rapidlocate-$VERSION-universal-apple-darwin")
  else
    cargo build --release --locked -p rapidlocate-cli ${target_args[@]+"${target_args[@]}"}
    triple="${TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
    [ -n "$triple" ] || fail "could not determine Rust host triple"
    cp "target/${TARGET:+$TARGET/}release/rapidlocate" "$OUT/rapidlocate-$VERSION-$triple"
    built+=("rapidlocate-$VERSION-$triple")
  fi
fi

# ---------------------------------------------------------------------------- checksums
[ "${#built[@]}" -gt 0 ] || fail "nothing was built"
cd "$OUT"
if command -v sha256sum >/dev/null; then
  sha256sum -- "${built[@]}" >SHA256SUMS
else
  shasum -a 256 -- "${built[@]}" >SHA256SUMS
fi
echo "✓ Built into $OUT:"
cat SHA256SUMS

# ---------------------------------------------------------------------------- local install (Linux)
if [ "$OS" = Linux ]; then
  do_install=0
  if [ "$INSTALL" = yes ]; then
    do_install=1
  elif [ "$INSTALL" = ask ] && [ -t 0 ] && [ -z "${CI:-}" ]; then
    echo
    if [ "$APP" = 1 ]; then
      prompt="Install locally to ~/.local/bin, ~/.local/share/applications/rapidlocate.desktop, and ~/.local/icons/rapidlocate.png? [y/N] "
    else
      prompt="Install rapidlocate CLI locally to ~/.local/bin? [y/N] "
    fi
    if read -r -p "$prompt" answer; then
      case "$answer" in
        y | Y | yes | YES | Yes | j | J | ja | JA | Ja) do_install=1 ;;
      esac
    fi
  fi
  if [ "$do_install" = 1 ]; then
    install_local
  fi
fi
