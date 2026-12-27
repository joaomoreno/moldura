#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

usage() {
    cat <<EOF
Usage: $(basename "$0") [rpi4|qemu]

Build a Moldura OS image using Buildroot.
  rpi4   Build Raspberry Pi 4 SD card / USB image (default)
  qemu   Build QEMU aarch64 test image

Environment variables:
  BR2_DL_DIR              Buildroot download cache directory
  BR2_CCACHE_DIR          Buildroot ccache directory
  MOLDURA_OUT_DIR         Custom Buildroot output directory (default: output/<board>)
  MOLDURA_CARGO_TARGET_DIR  Persistent Cargo target directory for Moldura cross-builds
  MOLDURA_INCREMENTAL     Set to 1 to skip defconfig and rebuild only moldura + rootfs/image
  MOLDURA_DEV             Set to 1 for a developer image (rpi4 only): adds Dropbear SSH
                          (keys from MOLDURA_CFG/authorized_keys), strace, evtest and
                          libdrm tests. Default output dir becomes output/<board>-dev.
                          Never ship developer images.
  JOBS                    Parallel make jobs (optional)
EOF
}

BOARD="${1:-rpi4}"
case "$BOARD" in
    -h|--help)
        usage
        exit 0
        ;;
    rpi4)
        DEFCONFIG="moldura_rpi4_defconfig"
        ;;
    qemu)
        DEFCONFIG="moldura_qemu_aarch64_defconfig"
        ;;
    *)
        echo "error: unknown board '$BOARD' (expected 'rpi4' or 'qemu')" >&2
        usage >&2
        exit 1
        ;;
esac

if [ ! -f "$REPO_ROOT/buildroot/configs/$DEFCONFIG" ]; then
    echo "error: missing defconfig buildroot/configs/$DEFCONFIG" >&2
    exit 1
fi

"$SCRIPT_DIR/fetch-buildroot.sh"

DEV_FRAGMENT=""
OUT_SUFFIX=""
if [ "${MOLDURA_DEV:-0}" = "1" ]; then
    DEV_FRAGMENT="$REPO_ROOT/buildroot/board/moldura-$BOARD/dev.fragment"
    if [ ! -f "$DEV_FRAGMENT" ]; then
        echo "error: MOLDURA_DEV=1 is not supported for board '$BOARD' (missing $DEV_FRAGMENT)" >&2
        exit 1
    fi
    OUT_SUFFIX="-dev"
fi

OUT_DIR="${MOLDURA_OUT_DIR:-$REPO_ROOT/output/$BOARD$OUT_SUFFIX}"
mkdir -p "$OUT_DIR"

if [ -n "${BR2_DL_DIR:-}" ]; then
    mkdir -p "$BR2_DL_DIR"
    export BR2_DL_DIR
fi

if [ -n "${BR2_CCACHE_DIR:-}" ]; then
    mkdir -p "$BR2_CCACHE_DIR"
    export BR2_CCACHE_DIR
fi

if [ -n "${MOLDURA_CARGO_TARGET_DIR:-}" ]; then
    mkdir -p "$MOLDURA_CARGO_TARGET_DIR"
    export MOLDURA_CARGO_TARGET_DIR
fi

MAKE_FLAGS=""
if [ -n "${JOBS:-}" ]; then
    MAKE_FLAGS="-j$JOBS"
fi

if [ "${MOLDURA_INCREMENTAL:-0}" = "1" ] && [ -f "$OUT_DIR/.config" ]; then
    echo "Incremental build in $OUT_DIR (rebuilding moldura + rootfs/image) ..."
    # shellcheck disable=SC2086
    make -C "$REPO_ROOT/buildroot-src" \
        O="$OUT_DIR" \
        BR2_EXTERNAL="$REPO_ROOT/buildroot" \
        $MAKE_FLAGS \
        moldura-dirclean moldura
else
    echo "Configuring $DEFCONFIG in $OUT_DIR ..."
    make -C "$REPO_ROOT/buildroot-src" \
        O="$OUT_DIR" \
        BR2_EXTERNAL="$REPO_ROOT/buildroot" \
        "$DEFCONFIG"
    if [ -n "$DEV_FRAGMENT" ]; then
        echo "Merging developer fragment $DEV_FRAGMENT ..."
        "$REPO_ROOT/buildroot-src/support/kconfig/merge_config.sh" -m -O "$OUT_DIR" \
            "$OUT_DIR/.config" "$DEV_FRAGMENT"
        make -C "$REPO_ROOT/buildroot-src" \
            O="$OUT_DIR" \
            BR2_EXTERNAL="$REPO_ROOT/buildroot" \
            olddefconfig
    fi
fi

echo "Building $BOARD image (this may take a while on a clean cache) ..."
# shellcheck disable=SC2086
make -C "$REPO_ROOT/buildroot-src" \
    O="$OUT_DIR" \
    BR2_EXTERNAL="$REPO_ROOT/buildroot" \
    $MAKE_FLAGS

echo ""
echo "Build complete. Output images in $OUT_DIR/images/:"
if [ -d "$OUT_DIR/images" ]; then
    find "$OUT_DIR/images" -maxdepth 2 -type f | LC_ALL=C sort | sed 's/^/  /'
fi
