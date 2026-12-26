#!/bin/sh
set -eu

BINARIES_DIR="$1"
BOARD_DIR="$(dirname "$0")"
GENIMAGE_CFG="${BOARD_DIR}/genimage.cfg"
GENIMAGE_TMP="${BUILD_DIR}/genimage.tmp"

mkdir -p "${BINARIES_DIR}/moldura-cfg"
cp -f "${BOARD_DIR}/autoboot.txt" "${BINARIES_DIR}/moldura-cfg/autoboot.txt"
cp -f "${BOARD_DIR}/moldura-cfg/"* "${BINARIES_DIR}/moldura-cfg/"
cp -f "${BOARD_DIR}/config.txt" "${BINARIES_DIR}/config.txt"
cp -f "${BOARD_DIR}/cmdline.txt" "${BINARIES_DIR}/cmdline.txt"

EMPTY_ROOT="$(mktemp -d)"
rm -rf "${GENIMAGE_TMP}"
trap 'rm -rf "${GENIMAGE_TMP}" "${EMPTY_ROOT}"' EXIT

genimage \
	--rootpath "${EMPTY_ROOT}" \
	--tmppath "${GENIMAGE_TMP}" \
	--inputpath "${BINARIES_DIR}" \
	--outputpath "${BINARIES_DIR}" \
	--config "${GENIMAGE_CFG}"
