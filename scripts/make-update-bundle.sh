#!/bin/sh
set -eu

usage() {
    cat <<'EOF'
Usage:
  make-update-bundle.sh --keygen <prefix>
  make-update-bundle.sh --version <ver> --boot <boot.vfat> --rootfs <rootfs.squashfs> \
      --key <ed25519-priv.pem> [options]

Options:
  --version <ver>       Release version (e.g. 0.2.0)
  --board <board>       Target board (default: rpi4)
  --min-version <ver>   Minimum compatible version (default: 0.1.0)
  --boot <path>         Path to boot.vfat image
  --rootfs <path>       Path to rootfs.squashfs image
  --key <path>          Path to Ed25519 private key (PEM)
  --url-base <url>      Base URL for latest-<board>.json download URL
  --notes <text>        Release notes string
  --out-dir <dir>       Output directory (default: ./output/ota)
  --keygen <prefix>     Generate Ed25519 <prefix>.key (PEM) and <prefix>.pub (hex)
  -h, --help            Show this help
EOF
}

sign_file_hex() {
    _key="$1"
    _in="$2"
    _out="$3"
    _tmp_sig="${_out}.bin"
    openssl pkeyutl -sign -inkey "$_key" -rawin -in "$_in" -out "$_tmp_sig"
    if command -v xxd >/dev/null 2>&1; then
        xxd -p -c 256 "$_tmp_sig" > "$_out"
    else
        od -An -tx1 -v "$_tmp_sig" | tr -d '[:space:]' > "$_out"
        printf '\n' >> "$_out"
    fi
    rm -f "$_tmp_sig"
}

keygen() {
    _prefix="$1"
    openssl genpkey -algorithm Ed25519 -out "${_prefix}.key"
    _der="$(mktemp)"
    openssl pkey -in "${_prefix}.key" -pubout -outform DER -out "$_der"
    # Ed25519 SPKI DER is 12-byte header + 32-byte raw public key
    tail -c 32 "$_der" | od -An -tx1 -v | tr -d '[:space:]' > "${_prefix}.pub"
    printf '\n' >> "${_prefix}.pub"
    rm -f "$_der"
    echo "Generated ${_prefix}.key and ${_prefix}.pub"
}

VERSION=""
BOARD="rpi4"
MIN_VERSION="0.1.0"
BOOT_IMG=""
ROOTFS_IMG=""
PRIV_KEY=""
URL_BASE="https://github.com/joaomoreno/moldura/releases/latest/download"
NOTES=""
OUT_DIR="./output/ota"

while [ "$#" -gt 0 ]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --keygen)
            shift
            [ "$#" -gt 0 ] || { echo "error: --keygen requires a prefix" >&2; exit 1; }
            keygen "$1"
            exit 0
            ;;
        --version)
            VERSION="$2"
            shift 2
            ;;
        --board)
            BOARD="$2"
            shift 2
            ;;
        --min-version)
            MIN_VERSION="$2"
            shift 2
            ;;
        --boot)
            BOOT_IMG="$2"
            shift 2
            ;;
        --rootfs)
            ROOTFS_IMG="$2"
            shift 2
            ;;
        --key)
            PRIV_KEY="$2"
            shift 2
            ;;
        --url-base)
            URL_BASE="${2%/}"
            shift 2
            ;;
        --notes)
            NOTES="$2"
            shift 2
            ;;
        --out-dir)
            OUT_DIR="$2"
            shift 2
            ;;
        *)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [ -z "$VERSION" ] || [ -z "$BOOT_IMG" ] || [ -z "$ROOTFS_IMG" ] || [ -z "$PRIV_KEY" ]; then
    echo "error: --version, --boot, --rootfs, and --key are required" >&2
    usage >&2
    exit 1
fi

[ -f "$BOOT_IMG" ] || { echo "error: boot image not found: $BOOT_IMG" >&2; exit 1; }
[ -f "$ROOTFS_IMG" ] || { echo "error: rootfs image not found: $ROOTFS_IMG" >&2; exit 1; }
[ -f "$PRIV_KEY" ] || { echo "error: private key not found: $PRIV_KEY" >&2; exit 1; }

mkdir -p "$OUT_DIR"
WORK_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT INT TERM

cp "$BOOT_IMG" "${WORK_DIR}/boot.vfat"
cp "$ROOTFS_IMG" "${WORK_DIR}/rootfs.squashfs"

BOOT_SHA="$(sha256sum "${WORK_DIR}/boot.vfat" | awk '{print $1}')"
BOOT_SIZE="$(wc -c < "${WORK_DIR}/boot.vfat" | tr -d '[:space:]')"
ROOTFS_SHA="$(sha256sum "${WORK_DIR}/rootfs.squashfs" | awk '{print $1}')"
ROOTFS_SIZE="$(wc -c < "${WORK_DIR}/rootfs.squashfs" | tr -d '[:space:]')"

ESC_NOTES="$(printf '%s' "$NOTES" | sed 's/\\/\\\\/g; s/"/\\"/g')"

cat > "${WORK_DIR}/manifest.json" <<EOF
{
  "version": "${VERSION}",
  "board": "${BOARD}",
  "min_version": "${MIN_VERSION}",
  "boot_sha256": "${BOOT_SHA}",
  "boot_size": ${BOOT_SIZE},
  "rootfs_sha256": "${ROOTFS_SHA}",
  "rootfs_size": ${ROOTFS_SIZE},
  "notes": "${ESC_NOTES}"
}
EOF

sign_file_hex "$PRIV_KEY" "${WORK_DIR}/manifest.json" "${WORK_DIR}/manifest.sig"

BUNDLE_NAME="moldura-${VERSION}-${BOARD}.mup"
BUNDLE_PATH="${OUT_DIR}/${BUNDLE_NAME}"
tar -cf "$BUNDLE_PATH" -C "$WORK_DIR" manifest.json manifest.sig boot.vfat rootfs.squashfs

BUNDLE_SHA="$(sha256sum "$BUNDLE_PATH" | awk '{print $1}')"
BUNDLE_SIZE="$(wc -c < "$BUNDLE_PATH" | tr -d '[:space:]')"
RELEASED_AT="$(date -u '+%Y-%m-%dT%H:%M:%SZ')"

FEED_NAME="latest-${BOARD}.json"
cat > "${OUT_DIR}/${FEED_NAME}" <<EOF
{
  "version": "${VERSION}",
  "url": "${URL_BASE}/${BUNDLE_NAME}",
  "size": ${BUNDLE_SIZE},
  "sha256": "${BUNDLE_SHA}",
  "notes": "${ESC_NOTES}",
  "min_version": "${MIN_VERSION}",
  "released_at": "${RELEASED_AT}"
}
EOF

sign_file_hex "$PRIV_KEY" "${OUT_DIR}/${FEED_NAME}" "${OUT_DIR}/${FEED_NAME}.sig"

echo "Built ${BUNDLE_PATH} (${BUNDLE_SIZE} bytes)"
echo "Signed ${OUT_DIR}/${FEED_NAME} and ${OUT_DIR}/${FEED_NAME}.sig"
