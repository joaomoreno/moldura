#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"
TARGET="aarch64-unknown-linux-gnu"

cd "$REPO_ROOT"

if ! command -v rustup >/dev/null 2>&1; then
    echo "error: rustup is not installed; install rustup and run: rustup target add $TARGET" >&2
    exit 1
fi

if ! rustup target list --installed | grep -qx "$TARGET"; then
    echo "Rust target '$TARGET' is not installed."
    echo "Install it with:"
    echo "  rustup target add $TARGET"
    exit 1
fi

echo "==> Checking moldura-core and moldura-web for $TARGET"
cargo check --target "$TARGET" -p moldura-core -p moldura-web

echo "==> Checking moldura-display (--no-default-features) for $TARGET"
cargo check --target "$TARGET" -p moldura-display --no-default-features

if [ -n "${PKG_CONFIG_SYSROOT_DIR:-}" ] || [ -n "${AARCH64_SYSROOT:-}" ]; then
    echo "==> Checking moldura-display (--no-default-features --features drm-backend) for $TARGET"
    cargo check --target "$TARGET" -p moldura-display --no-default-features --features drm-backend
else
    echo "==> Skipping drm-backend cross-check (no aarch64 sysroot configured)."
    echo "    To check drm-backend for $TARGET, provide an aarch64 sysroot with libdrm/libgbm:"
    echo "      PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_SYSROOT_DIR=/path/to/aarch64-sysroot \\"
    echo "      PKG_CONFIG_PATH=/path/to/aarch64-sysroot/usr/lib/pkgconfig \\"
    echo "      cargo check --target $TARGET -p moldura-display --no-default-features --features drm-backend"
fi

echo "Cross-compile checks passed."
