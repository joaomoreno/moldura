#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

VERSION_FILE="$SCRIPT_DIR/buildroot.version"
if [ ! -f "$VERSION_FILE" ]; then
    echo "error: missing $VERSION_FILE" >&2
    exit 1
fi

VERSION="$(tr -d '[:space:]' < "$VERSION_FILE")"
if [ -z "$VERSION" ]; then
    echo "error: empty $VERSION_FILE" >&2
    exit 1
fi

# Pinned SHA-256 for the official Buildroot release tarball.
EXPECTED_SHA256="5a59e7501b0b4ec52c41f4bfa79412320e0b37eae5f719605a258e8d0c6fc7fb"
if [ "$VERSION" != "2026.02.3" ]; then
    EXPECTED_SHA256="${BUILDROOT_SHA256:-}"
fi

DEST_DIR="$REPO_ROOT/buildroot-src"
STAMP_FILE="$DEST_DIR/.buildroot-version"

if [ -f "$STAMP_FILE" ] && [ "$(cat "$STAMP_FILE")" = "$VERSION" ] && [ -f "$DEST_DIR/Makefile" ]; then
    echo "Buildroot $VERSION already present in $DEST_DIR"
    exit 0
fi

TARBALL="buildroot-${VERSION}.tar.xz"
URL="https://buildroot.org/downloads/${TARBALL}"

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

echo "Downloading $URL ..."
curl -fsSL --retry 3 --retry-delay 2 -o "$TMP_DIR/$TARBALL" "$URL"

ACTUAL_SHA256="$(sha256sum "$TMP_DIR/$TARBALL" | awk '{print $1}')"
if [ -n "$EXPECTED_SHA256" ]; then
    if [ "$ACTUAL_SHA256" != "$EXPECTED_SHA256" ]; then
        echo "error: sha256 mismatch for $TARBALL" >&2
        echo "  expected: $EXPECTED_SHA256" >&2
        echo "  actual:   $ACTUAL_SHA256" >&2
        exit 1
    fi
    echo "Verified sha256: $ACTUAL_SHA256"
else
    echo "warning: no pinned sha256 for Buildroot $VERSION (actual: $ACTUAL_SHA256)" >&2
fi

rm -rf "$DEST_DIR"
mkdir -p "$DEST_DIR"
tar -xJf "$TMP_DIR/$TARBALL" --strip-components=1 -C "$DEST_DIR"
printf '%s\n' "$VERSION" > "$STAMP_FILE"
echo "Extracted Buildroot $VERSION into $DEST_DIR"
