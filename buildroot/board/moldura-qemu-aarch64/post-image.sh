#!/bin/sh
set -eu

BINARIES_DIR="$1"
BOARD_DIR="$(dirname "$0")"
RPI4_BOARD_DIR="${BOARD_DIR}/../moldura-rpi4"
GENIMAGE_CFG="${BOARD_DIR}/genimage.cfg"
GENIMAGE_TMP="${BUILD_DIR}/genimage.tmp"

mkdir -p "${BINARIES_DIR}/moldura-cfg"
cp -f "${RPI4_BOARD_DIR}/moldura-cfg/"* "${BINARIES_DIR}/moldura-cfg/"

EMPTY_ROOT="$(mktemp -d)"
rm -rf "${GENIMAGE_TMP}"
trap 'rm -rf "${GENIMAGE_TMP}" "${EMPTY_ROOT}"' EXIT

genimage \
	--rootpath "${EMPTY_ROOT}" \
	--tmppath "${GENIMAGE_TMP}" \
	--inputpath "${BINARIES_DIR}" \
	--outputpath "${BINARIES_DIR}" \
	--config "${GENIMAGE_CFG}"
