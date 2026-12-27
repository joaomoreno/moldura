#!/bin/sh
# Unit tests for Moldura's rootfs-overlay shell libraries and helpers.
# Runs on the host with plain directories/fake sysfs; no root or mounts needed.
#
# Usage: ./scripts/test-os-scripts.sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"
OVERLAY="${REPO_ROOT}/buildroot/board/moldura-rpi4/rootfs_overlay"
BOARD="${REPO_ROOT}/buildroot/board/moldura-rpi4"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT INT TERM

PASS=0
FAIL=0

ok() {
    PASS=$((PASS + 1))
    printf 'ok   - %s\n' "$1"
}

not_ok() {
    FAIL=$((FAIL + 1))
    printf 'FAIL - %s\n' "$1" >&2
}

check() {
    _desc="$1"
    shift
    if "$@"; then ok "$_desc"; else not_ok "$_desc"; fi
}

check_eq() {
    if [ "$2" = "$3" ]; then
        ok "$1"
    else
        not_ok "$1 (expected '$3', got '$2')"
    fi
}

# shellcheck source=/dev/null
. "${OVERLAY}/usr/lib/moldura/slots.sh"

# --- slot numbering -------------------------------------------------------
check_eq "slot A boot partition" "$(moldura_slot_boot_part A)" "2"
check_eq "slot B boot partition" "$(moldura_slot_boot_part B)" "3"
check_eq "slot B rootfs partition" "$(moldura_slot_rootfs_part B)" "5"
check_eq "other slot of A" "$(moldura_other_slot A)" "B"
check_eq "rootfs B PARTUUID" "$(moldura_part_uuid 5)" "4d4f4c44-5552-4100-0000-000000000005"
check "invalid slot rejected" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; ! moldura_slot_boot_part C"

# --- autoboot.txt ---------------------------------------------------------
expected_autoboot="$(printf '[all]\ntryboot_a_b=1\nboot_partition=2\n[tryboot]\nboot_partition=3')"
check_eq "rendered autoboot has [tryboot]" "$(moldura_render_autoboot 2 3)" "$expected_autoboot"
check_eq "shipped autoboot.txt matches renderer" "$(cat "${BOARD}/autoboot.txt")" "$expected_autoboot"

mkdir -p "$WORK/cfg"
printf 'old\n' > "$WORK/cfg/autoboot.txt"
MOLDURA_CFG_DIR="$WORK/cfg" moldura_write_autoboot 3 2
check_eq "write_autoboot into CFG dir (commit B)" "$(cat "$WORK/cfg/autoboot.txt")" \
    "$(printf '[all]\ntryboot_a_b=1\nboot_partition=3\n[tryboot]\nboot_partition=2')"
check "no temp file left in CFG dir" test ! -e "$WORK/cfg/autoboot.txt.tmp"

# --- mountpoint lookup ----------------------------------------------------
printf '/dev/root / squashfs ro 0 0\n/dev/mmcblk0p1 /boot vfat ro 0 0\n' > "$WORK/mounts"
check_eq "CFG mountpoint found" "$(MOLDURA_PROC_MOUNTS="$WORK/mounts" moldura_mountpoint_of /dev/mmcblk0p1)" "/boot"
check "unmounted device not found" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; ! MOLDURA_PROC_MOUNTS='$WORK/mounts' moldura_mountpoint_of /dev/mmcblk0p3"

# --- cmdline.txt patching + usercfg carry-over ----------------------------
mkdir -p "$WORK/target" "$WORK/active"
cp "${BOARD}/cmdline.txt" "$WORK/target/cmdline.txt"
printf 'dtoverlay=vc4-kms-dsi-ili9881-7inch\n' > "$WORK/active/usercfg.txt"
printf '# stock\n' > "$WORK/target/usercfg.txt"
moldura_prepare_slot_boot_dir "$WORK/target" B "$WORK/active"
check "slot B cmdline points at ROOTFS_B" grep -q 'root=PARTUUID=4d4f4c44-5552-4100-0000-000000000005 ' "$WORK/target/cmdline.txt"
check "slot B cmdline no longer mentions ROOTFS_A" sh -c "! grep -q '000000000004' '$WORK/target/cmdline.txt'"
check_eq "cmdline stays a single line" "$(wc -l < "$WORK/target/cmdline.txt" | tr -d ' ')" "1"
check_eq "other cmdline args preserved" \
    "$(sed 's/root=PARTUUID=[^ ]*//' "$WORK/target/cmdline.txt")" \
    "$(sed 's/root=PARTUUID=[^ ]*//' "${BOARD}/cmdline.txt")"
check_eq "usercfg.txt carried over" "$(cat "$WORK/target/usercfg.txt")" "dtoverlay=vc4-kms-dsi-ili9881-7inch"
moldura_prepare_slot_boot_dir "$WORK/target" A ""
check "slot A cmdline points at ROOTFS_A" grep -q 'root=PARTUUID=4d4f4c44-5552-4100-0000-000000000004 ' "$WORK/target/cmdline.txt"
mkdir -p "$WORK/qemu"
check "missing cmdline.txt (QEMU) is a no-op" moldura_prepare_slot_boot_dir "$WORK/qemu" B ""
check "shipped config.txt includes usercfg.txt last" sh -c "tail -n 1 '${BOARD}/config.txt' | grep -qx 'include usercfg.txt'"

# --- EEPROM gate ----------------------------------------------------------
mkdir -p "$WORK/dt-new/chosen/bootloader" "$WORK/dt-old/chosen/bootloader" "$WORK/dt-qemu" "$WORK/dt-pi-nobl"
# 0x61c8f240 = 1640559168 (2021-12-26), 0x5f000000 = 1593835520 (2020-07-04)
printf '\141\310\362\100' > "$WORK/dt-new/chosen/bootloader/build-timestamp"
printf '\137\000\000\000' > "$WORK/dt-old/chosen/bootloader/build-timestamp"
printf 'Raspberry Pi 4 Model B Rev 1.4\000' > "$WORK/dt-pi-nobl/model"
printf 'linux,dummy-virt\000' > "$WORK/dt-qemu/model"
check_eq "EEPROM timestamp decoded (big endian)" "$(MOLDURA_DT_ROOT="$WORK/dt-new" moldura_eeprom_timestamp)" "1640559168"
check "new EEPROM supports tryboot" env MOLDURA_DT_ROOT="$WORK/dt-new" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; moldura_eeprom_supports_tryboot"
check "old EEPROM rejected" env MOLDURA_DT_ROOT="$WORK/dt-old" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; ! moldura_eeprom_supports_tryboot"
check "Pi without bootloader node rejected" env MOLDURA_DT_ROOT="$WORK/dt-pi-nobl" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; ! moldura_eeprom_supports_tryboot"
check "non-Pi (QEMU) not gated" env MOLDURA_DT_ROOT="$WORK/dt-qemu" sh -c ". '${OVERLAY}/usr/lib/moldura/slots.sh'; moldura_eeprom_supports_tryboot"

# --- moldura.conf MAX_RESOLUTION ------------------------------------------
conf_res() {
    printf 'MAX_RESOLUTION=%s\r\n' "$1" > "$WORK/moldura.conf"
    (
        # shellcheck source=/dev/null
        . "${OVERLAY}/usr/lib/moldura/conf.sh"
        load_moldura_conf "$WORK/moldura.conf" 2>/dev/null
        printf '%s' "${MOLDURA_MAX_RESOLUTION:-<unset>}"
    )
}
check_eq "MAX_RESOLUTION WxH accepted" "$(conf_res 1280x720)" "1280x720"
check_eq "MAX_RESOLUTION native accepted" "$(conf_res native)" "native"
check_eq "MAX_RESOLUTION garbage rejected" "$(conf_res 12x34x5)" "<unset>"
check_eq "MAX_RESOLUTION zero rejected" "$(conf_res 0x720)" "<unset>"
check_eq "MAX_RESOLUTION empty ignored" "$(conf_res '')" "<unset>"

# --- kernel config checker ------------------------------------------------
printf 'CONFIG_A=y\nCONFIG_B=y|m\n' > "$WORK/req.config"
printf 'CONFIG_A=y\nCONFIG_B=m\n' > "$WORK/good.config"
printf 'CONFIG_A=m\n# CONFIG_B is not set\n' > "$WORK/bad.config"
check "kernel config check passes" "${SCRIPT_DIR}/check-kernel-config.sh" "$WORK/req.config" "$WORK/good.config"
check "kernel config check catches dropped symbols" sh -c "! '${SCRIPT_DIR}/check-kernel-config.sh' '$WORK/req.config' '$WORK/bad.config' 2>/dev/null"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
