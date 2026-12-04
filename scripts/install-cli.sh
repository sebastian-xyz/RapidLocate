#!/bin/sh
# Installs the `rapidlocate` command line from a GitHub release on Linux x86_64 (a NAS, a home
# server): downloads the static build, checks it against the release's SHA256SUMS and,
# with --attestation, against GitHub's build attestation, then puts it into PREFIX/bin.
#
# Usage: sh install-cli.sh [options]
#   --version VERSION   e.g. 1.0.0 (default: the latest release)
#   --prefix DIR        install into DIR/bin (default: ~/.local; /usr/local needs root)
#   --attestation       also verify the build attestation (needs the GitHub CLI, gh)
#   -h, --help          this text
#
# Read it before you run it; it changes nothing but PREFIX/bin/rapidlocate. In a container,
# use the image instead: ghcr.io/sebastian-xyz/rapidlocate-cli (docs/cli.md).
set -eu

REPO="sebastian-xyz/RapidLocate"
BASE="${RAPIDLOCATE_DOWNLOAD_URL:-https://github.com/$REPO/releases}"
VERSION=""
PREFIX="${HOME}/.local"
ATTEST=0

fail() {
  echo "✗ $*" >&2
  exit 1
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:?--version needs a value}"; shift ;;
    --prefix) PREFIX="${2:?--prefix needs a directory}"; shift ;;
    --attestation) ATTEST=1 ;;
    -h | --help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) fail "unknown option $1 (see --help)" ;;
  esac
  shift
done

[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] ||
  fail "release builds are for Linux x86_64; elsewhere build it: cargo build --release -p rapidlocate-cli"
command -v curl >/dev/null || fail "curl is needed"
command -v sha256sum >/dev/null || fail "sha256sum is needed"

if [ -z "$VERSION" ]; then
  # The latest release redirects to its tag.
  latest="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$BASE/latest")" || fail "cannot reach $BASE"
  VERSION="${latest##*/}"
fi
VERSION="${VERSION#v}"
case "$VERSION" in
  [0-9]*.[0-9]*.[0-9]*) ;;
  *) fail "no release version found ($VERSION)" ;;
esac

NAME="rapidlocate-$VERSION-x86_64-unknown-linux-musl"
URL="$BASE/download/v$VERSION"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading rapidlocate $VERSION …"
curl -fsSL -o "$TMP/$NAME" "$URL/$NAME" || fail "cannot download $URL/$NAME"
curl -fsSL -o "$TMP/SHA256SUMS" "$URL/SHA256SUMS" || fail "cannot download $URL/SHA256SUMS"

# Only the line of this file; a missing line is a failure, not a pass.
grep "  $NAME\$" "$TMP/SHA256SUMS" >"$TMP/expected" || fail "SHA256SUMS does not list $NAME"
(cd "$TMP" && sha256sum -c --status expected) || fail "checksum mismatch: the download is not the released file"
echo "✓ checksum"

if [ "$ATTEST" = 1 ]; then
  command -v gh >/dev/null || fail "--attestation needs the GitHub CLI (gh)"
  gh attestation verify "$TMP/$NAME" --repo "$REPO" >/dev/null || fail "the build attestation does not match"
  echo "✓ attestation"
fi

mkdir -p "$PREFIX/bin"
chmod 755 "$TMP/$NAME"
# Moved into place in one step: a running copy is never half-written.
cp "$TMP/$NAME" "$PREFIX/bin/.rapidlocate.new"
mv -f "$PREFIX/bin/.rapidlocate.new" "$PREFIX/bin/rapidlocate"
echo "✓ installed $("$PREFIX/bin/rapidlocate" --version 2>/dev/null || echo "rapidlocate $VERSION") to $PREFIX/bin"
case ":$PATH:" in
  *":$PREFIX/bin:"*) ;;
  *) echo "! $PREFIX/bin is not on your PATH" ;;
esac
