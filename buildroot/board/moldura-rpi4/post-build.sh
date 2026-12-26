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
