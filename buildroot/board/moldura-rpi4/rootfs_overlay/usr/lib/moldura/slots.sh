#!/bin/sh
# A/B slot helpers for Moldura OTA updates (Raspberry Pi tryboot).
#
# Partition layout (frozen, see issues/README.md):
#   1 MOLDURA_CFG  2 BOOT_A  3 BOOT_B  4 ROOTFS_A  5 ROOTFS_B  6 MOLDURA_DATA
# PARTUUIDs are 4d4f4c44-5552-4100-0000-00000000000N.
#
# Requires disk.sh (moldura_resolve_part) to be sourced first for the
# device-resolving helpers. The *_dir helpers operate on plain directories so
# they can be unit tested (scripts/test-os-scripts.sh).

MOLDURA_PARTUUID_PREFIX="4d4f4c44-5552-4100-0000-00000000000"
# tryboot_a_b in autoboot.txt needs a bootloader EEPROM from 2021-12-02 or newer.
MOLDURA_MIN_EEPROM_TS="${MOLDURA_MIN_EEPROM_TS:-1638403200}"

moldura_slot_boot_part() {
	case "$1" in
		A) printf '2\n' ;;
		B) printf '3\n' ;;
		*) return 1 ;;
	esac
}

moldura_slot_rootfs_part() {
	case "$1" in
		A) printf '4\n' ;;
		B) printf '5\n' ;;
		*) return 1 ;;
	esac
}

moldura_other_slot() {
	case "$1" in
		A) printf 'B\n' ;;
		B) printf 'A\n' ;;
		*) return 1 ;;
	esac
}

moldura_part_uuid() {
	printf '%s%s\n' "$MOLDURA_PARTUUID_PREFIX" "$1"
}

# moldura_render_autoboot <committed_boot_part> <tryboot_boot_part>
moldura_render_autoboot() {
	printf '[all]\ntryboot_a_b=1\nboot_partition=%s\n[tryboot]\nboot_partition=%s\n' "$1" "$2"
}

# moldura_fat_replace <src_file> <dest_file>
# Copy then rename so a power cut leaves either the old or the new file.
moldura_fat_replace() {
	_src="$1"
	_dst="$2"
	cp -f "$_src" "${_dst}.tmp" || return 1
	sync
	mv -f "${_dst}.tmp" "$_dst" || return 1
	sync
}

# moldura_patch_cmdline <cmdline.txt> <rootfs_partuuid>
# Point root=PARTUUID=... at the given rootfs. Missing cmdline.txt (QEMU) is a no-op.
moldura_patch_cmdline() {
	_file="$1"
	_uuid="$2"
	[ -f "$_file" ] || return 0
	if ! grep -q 'root=PARTUUID=' "$_file"; then
		printf 'moldura-slots: %s has no root=PARTUUID=; leaving unchanged\n' "$_file" >&2
		return 0
	fi
	_tmp="${_file}.new"
	sed "s/root=PARTUUID=[^[:space:]]*/root=PARTUUID=${_uuid}/" "$_file" > "$_tmp" || return 1
	if ! grep -q "root=PARTUUID=${_uuid}" "$_tmp"; then
		rm -f "$_tmp"
		printf 'moldura-slots: failed to patch %s\n' "$_file" >&2
		return 1
	fi
	moldura_fat_replace "$_tmp" "$_file"
	_rc=$?
	rm -f "$_tmp"
	return "$_rc"
}

# moldura_prepare_slot_boot_dir <target_boot_dir> <target_slot> [active_boot_dir]
# Make a freshly written boot partition boot its own rootfs and carry over the
# user's usercfg.txt (display overlays etc.) from the running slot.
moldura_prepare_slot_boot_dir() {
	_tdir="$1"
	_tslot="$2"
	_adir="${3:-}"
	_rootfs_part="$(moldura_slot_rootfs_part "$_tslot")" || return 1
	moldura_patch_cmdline "${_tdir}/cmdline.txt" "$(moldura_part_uuid "$_rootfs_part")" || return 1
	if [ -n "$_adir" ] && [ -f "${_adir}/usercfg.txt" ]; then
		moldura_fat_replace "${_adir}/usercfg.txt" "${_tdir}/usercfg.txt" || return 1
	fi
	return 0
}

# moldura_prepare_slot_boot <target_slot> <target_boot_dev> [active_boot_dev]
moldura_prepare_slot_boot() {
	_pslot="$1"
	_pdev="$2"
	_padev="${3:-}"
	_tmnt="$(mktemp -d /tmp/moldura-slot-target.XXXXXX)" || return 1
	if ! mount -t vfat -o rw "$_pdev" "$_tmnt"; then
		rmdir "$_tmnt" 2>/dev/null || true
		printf 'moldura-slots: cannot mount %s\n' "$_pdev" >&2
		return 1
	fi
	_amnt=""
	if [ -n "$_padev" ]; then
		_amnt="$(mktemp -d /tmp/moldura-slot-active.XXXXXX)" || _amnt=""
		if [ -n "$_amnt" ] && ! mount -t vfat -o ro "$_padev" "$_amnt"; then
			rmdir "$_amnt" 2>/dev/null || true
			_amnt=""
		fi
	fi
	moldura_prepare_slot_boot_dir "$_tmnt" "$_pslot" "$_amnt"
	_prc=$?
	sync
	if [ -n "$_amnt" ]; then
		umount "$_amnt" 2>/dev/null || true
		rmdir "$_amnt" 2>/dev/null || true
	fi
	umount "$_tmnt" || _prc=1
	rmdir "$_tmnt" 2>/dev/null || true
	return "$_prc"
}

moldura_resolve_cfg_dev() {
	if [ -n "${MOLDURA_CFG_DEV:-}" ]; then
		printf '%s\n' "$MOLDURA_CFG_DEV"
		return 0
	fi
	if command -v moldura_resolve_part >/dev/null 2>&1; then
		moldura_resolve_part 1 "$(moldura_part_uuid 1)" "MOLDURA_CFG"
		return $?
	fi
	return 1
}

# moldura_mountpoint_of <device> -> prints the first mountpoint of <device>, if any.
moldura_mountpoint_of() {
	_dev="$(readlink -f "$1" 2>/dev/null || printf '%s' "$1")"
	_mounts="${MOLDURA_PROC_MOUNTS:-/proc/mounts}"
	[ -r "$_mounts" ] || return 1
	while read -r _mdev _mpt _rest; do
		_mreal="$(readlink -f "$_mdev" 2>/dev/null || printf '%s' "$_mdev")"
		if [ "$_mreal" = "$_dev" ]; then
			printf '%s\n' "$_mpt"
			return 0
		fi
	done < "$_mounts"
	return 1
}

# moldura_write_autoboot <committed_boot_part> <tryboot_boot_part>
# MOLDURA_CFG is normally already mounted read-only at /boot, and the kernel
# refuses a second rw mount of the same device (EBUSY). Remount in place then.
# MOLDURA_CFG_DIR (tests) writes into a plain directory instead.
moldura_write_autoboot() {
	_committed="$1"
	_try="$2"
	_rendered="$(mktemp /tmp/moldura-autoboot.XXXXXX)" || return 1
	moldura_render_autoboot "$_committed" "$_try" > "$_rendered"

	if [ -n "${MOLDURA_CFG_DIR:-}" ]; then
		moldura_fat_replace "$_rendered" "${MOLDURA_CFG_DIR}/autoboot.txt"
		_wrc=$?
		rm -f "$_rendered"
		return "$_wrc"
	fi

	_cdev="$(moldura_resolve_cfg_dev || true)"
	if [ -z "$_cdev" ]; then
		rm -f "$_rendered"
		printf 'moldura-slots: could not resolve MOLDURA_CFG partition\n' >&2
		return 1
	fi

	_wrc=1
	if _mp="$(moldura_mountpoint_of "$_cdev")"; then
		if mount -o remount,rw "$_mp"; then
			moldura_fat_replace "$_rendered" "${_mp}/autoboot.txt"
			_wrc=$?
			mount -o remount,ro "$_mp" 2>/dev/null || true
		fi
	else
		_cmnt="$(mktemp -d /tmp/moldura-cfg.XXXXXX)" || { rm -f "$_rendered"; return 1; }
		if mount -t vfat -o rw "$_cdev" "$_cmnt"; then
			moldura_fat_replace "$_rendered" "${_cmnt}/autoboot.txt"
			_wrc=$?
			umount "$_cmnt" || _wrc=1
		fi
		rmdir "$_cmnt" 2>/dev/null || true
	fi
	rm -f "$_rendered"
	return "$_wrc"
}

# moldura_eeprom_timestamp -> bootloader build time (unix seconds) from the
# device tree, if the firmware exposes it.
moldura_eeprom_timestamp() {
	_dt="${MOLDURA_DT_ROOT:-/proc/device-tree}"
	_f="${_dt}/chosen/bootloader/build-timestamp"
	[ -r "$_f" ] || return 1
	od -An -tu1 -N4 "$_f" | awk 'NF >= 4 { printf "%d\n", ($1 * 16777216) + ($2 * 65536) + ($3 * 256) + $4; found = 1 } END { exit found ? 0 : 1 }'
}

# moldura_eeprom_supports_tryboot -> 0 if A/B tryboot is supported (or not a Pi).
moldura_eeprom_supports_tryboot() {
	_dt="${MOLDURA_DT_ROOT:-/proc/device-tree}"
	if _ts="$(moldura_eeprom_timestamp)"; then
		[ "$_ts" -ge "$MOLDURA_MIN_EEPROM_TS" ]
		return $?
	fi
	# No bootloader node: only a problem on real Raspberry Pi hardware, where
	# it means a very old bootloader. QEMU/other boards are not gated.
	if [ -r "${_dt}/model" ] && tr -d '\000' < "${_dt}/model" | grep -q 'Raspberry Pi'; then
		return 1
	fi
	return 0
}
