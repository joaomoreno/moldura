#!/bin/sh
# Device-agnostic boot disk and partition resolution for Moldura.
# Supports SD cards (mmcblk0pN), USB mass storage (sdXN), and QEMU virtio (vdXN).

moldura_disk_part_path() {
	_disk="${1#/dev/}"
	_part_num="$2"
	case "$_disk" in
		*[0-9])
			printf '/dev/%sp%s\n' "$_disk" "$_part_num"
			;;
		*)
			printf '/dev/%s%s\n' "$_disk" "$_part_num"
			;;
	esac
}

moldura_boot_disk() {
	_mountinfo="${MOLDURA_MOUNTINFO:-/proc/self/mountinfo}"
	_sys_block="${MOLDURA_SYS_DEV_BLOCK:-/sys/dev/block}"
	[ -r "$_mountinfo" ] || return 1

	_majmin=$(awk '$5 == "/" { print $3; exit }' "$_mountinfo" 2>/dev/null || true)
	[ -n "$_majmin" ] || return 1

	_dev_dir="${_sys_block}/${_majmin}"
	[ -e "$_dev_dir" ] || return 1

	_real=$(readlink -f "$_dev_dir" 2>/dev/null || true)
	[ -n "$_real" ] && [ -e "${_real}/partition" ] || return 1

	basename "$(dirname "$_real")"
}

moldura_resolve_part() {
	_part_num="$1"
	_partuuid="${2:-}"
	_label="${3:-}"

	if _boot_disk=$(moldura_boot_disk); then
		_cand=$(moldura_disk_part_path "$_boot_disk" "$_part_num")
		if [ -b "$_cand" ]; then
			printf '%s\n' "$_cand"
			return 0
		fi
	fi

	_has_blkid=0
	if command -v blkid >/dev/null 2>&1; then
		_has_blkid=1
	fi

	if [ "$_has_blkid" -eq 1 ] && [ -n "$_partuuid" ]; then
		_by_partuuid=$(blkid -t "PARTUUID=${_partuuid}" -o device 2>/dev/null | head -n 1 || true)
		if [ -n "$_by_partuuid" ] && [ -b "$_by_partuuid" ]; then
			printf '%s\n' "$_by_partuuid"
			return 0
		fi
	fi

	if [ -n "$_partuuid" ] && [ -b "/dev/disk/by-partuuid/${_partuuid}" ]; then
		readlink -f "/dev/disk/by-partuuid/${_partuuid}"
		return 0
	fi

	if [ -n "$_label" ]; then
		if [ "$_has_blkid" -eq 1 ]; then
			_by_label=$(blkid -L "$_label" 2>/dev/null || true)
			if [ -n "$_by_label" ] && [ -b "$_by_label" ]; then
				printf '%s\n' "$_by_label"
				return 0
			fi
		fi
		if [ -b "/dev/disk/by-label/${_label}" ]; then
			readlink -f "/dev/disk/by-label/${_label}"
			return 0
		fi
	fi

	for _disk in mmcblk0 sda vda; do
		_cand=$(moldura_disk_part_path "$_disk" "$_part_num")
		[ -b "$_cand" ] || continue
		if [ "$_has_blkid" -eq 0 ]; then
			printf '%s\n' "$_cand"
			return 0
		fi
		if [ -n "$_label" ]; then
			_cand_lbl=$(blkid -s LABEL -o value "$_cand" 2>/dev/null || true)
			if [ "$_cand_lbl" = "$_label" ]; then
				printf '%s\n' "$_cand"
				return 0
			fi
		fi
		if [ -n "$_partuuid" ]; then
			_cand_pu=$(blkid -s PARTUUID -o value "$_cand" 2>/dev/null || true)
			if [ "$_cand_pu" = "$_partuuid" ]; then
				printf '%s\n' "$_cand"
				return 0
			fi
		fi
	done

	return 1
}

moldura_split_disk_and_part() {
	_dev="$1"
	case "$_dev" in
		/dev/mmcblk*p[0-9]*|/dev/nvme*p[0-9]*|/dev/loop*p[0-9]*)
			# shellcheck disable=SC2034
			DISK_DEV="${_dev%p*}"
			# shellcheck disable=SC2034
			PART_NUM="${_dev##*p}"
			return 0
			;;
		/dev/vd[a-z]*[0-9]*|/dev/sd[a-z]*[0-9]*|/dev/hd[a-z]*[0-9]*)
			# shellcheck disable=SC2034
			PART_NUM="${_dev##*[a-z]}"
			# shellcheck disable=SC2034
			DISK_DEV="${_dev%"$PART_NUM"}"
			return 0
			;;
		*)
			return 1
			;;
	esac
}
