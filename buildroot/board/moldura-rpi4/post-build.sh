#!/bin/sh
set -eu

TARGET_DIR="$1"

# Mount points for read-only SquashFS rootfs
mkdir -p "${TARGET_DIR}/boot" \
	"${TARGET_DIR}/data" \
	"${TARGET_DIR}/tmp" \
	"${TARGET_DIR}/run" \
	"${TARGET_DIR}/var"

# Ensure init scripts and helper scripts are executable
for dir in "${TARGET_DIR}/etc/init.d" "${TARGET_DIR}/usr/libexec/moldura"; do
	if [ -d "${dir}" ]; then
		find "${dir}" -maxdepth 1 -type f -exec chmod 0755 {} +
	fi
done

# Remove unused or conflicting Buildroot init scripts
rm -f "${TARGET_DIR}/etc/init.d/S01seedrng" \
	"${TARGET_DIR}/etc/init.d/S40network" \
	"${TARGET_DIR}/etc/init.d/S50crond"

# Defer syslogd/klogd until after display and network-web start
if [ -f "${TARGET_DIR}/etc/init.d/S01syslogd" ]; then
	mv -f "${TARGET_DIR}/etc/init.d/S01syslogd" "${TARGET_DIR}/etc/init.d/S50syslogd"
fi
if [ -f "${TARGET_DIR}/etc/init.d/S02klogd" ]; then
	mv -f "${TARGET_DIR}/etc/init.d/S02klogd" "${TARGET_DIR}/etc/init.d/S51klogd"
fi

# Strip no-op remount rw / (SquashFS root) and swapon -a (no swap) from inittab
if [ -f "${TARGET_DIR}/etc/inittab" ]; then
	sed -i '/mount -o remount,rw \//d; /swapon -a/d' "${TARGET_DIR}/etc/inittab"
fi

# Developer images (MOLDURA_DEV=1, dev.fragment) ship Dropbear: take root's
# authorized_keys from the user-editable MOLDURA_CFG partition (/boot).
if [ -x "${TARGET_DIR}/usr/sbin/dropbear" ]; then
	mkdir -p "${TARGET_DIR}/root/.ssh"
	chmod 0700 "${TARGET_DIR}/root" "${TARGET_DIR}/root/.ssh"
	ln -snf /boot/authorized_keys "${TARGET_DIR}/root/.ssh/authorized_keys"
else
	rm -rf "${TARGET_DIR}/root/.ssh"
fi
