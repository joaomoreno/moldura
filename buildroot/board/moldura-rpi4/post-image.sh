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
cp -f "${BOARD_DIR}/usercfg.txt" "${BINARIES_DIR}/usercfg.txt"
cp -f "${BOARD_DIR}/cmdline.txt" "${BINARIES_DIR}/cmdline.txt"

# Fail loudly if Kconfig silently dropped a symbol we depend on (e.g. DRM_VC4
# needs SND && SND_SOC). The kernel is built from a custom tarball -> linux-custom.
KERNEL_CONFIG=""
for _cfg in "${BUILD_DIR}/linux-custom/.config" "${BUILD_DIR}"/linux-[0-9a-f]*/.config; do
	if [ -f "${_cfg}" ]; then
		KERNEL_CONFIG="${_cfg}"
		break
	fi
done
if [ -z "${KERNEL_CONFIG}" ]; then
	echo "error: could not find the built kernel .config under ${BUILD_DIR}" >&2
	exit 1
fi
"${BR2_EXTERNAL_MOLDURA_PATH}/../scripts/check-kernel-config.sh" \
	"${BOARD_DIR}/kernel-required.config" "${KERNEL_CONFIG}"

# Fail loudly if depmod produced an empty modules.dep (e.g. compressed .ko.xz
# modules built against a kmod/depmod without XZ support).
if [ -d "${TARGET_DIR}/lib/modules" ]; then
	MODULES_DEP="$(find "${TARGET_DIR}/lib/modules" -maxdepth 2 -name modules.dep | head -n 1)"
	if [ -z "${MODULES_DEP}" ] || [ ! -s "${MODULES_DEP}" ]; then
		echo "error: ${MODULES_DEP:-modules.dep} is missing or empty; check CONFIG_MODULE_COMPRESS vs kmod" >&2
		exit 1
	fi
fi

EMPTY_ROOT="$(mktemp -d)"
rm -rf "${GENIMAGE_TMP}"
trap 'rm -rf "${GENIMAGE_TMP}" "${EMPTY_ROOT}"' EXIT

genimage \
	--rootpath "${EMPTY_ROOT}" \
	--tmppath "${GENIMAGE_TMP}" \
	--inputpath "${BINARIES_DIR}" \
	--outputpath "${BINARIES_DIR}" \
	--config "${GENIMAGE_CFG}"
