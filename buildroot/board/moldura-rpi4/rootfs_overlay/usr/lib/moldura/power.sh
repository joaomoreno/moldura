#!/bin/sh
# Under-voltage detection via the Raspberry Pi firmware hwmon driver
# (CONFIG_SENSORS_RASPBERRYPI_HWMON, hwmon name "rpi_volt").

# moldura_find_rpi_volt [hwmon_root] -> prints the rpi_volt hwmon directory.
moldura_find_rpi_volt() {
	_hroot="${1:-/sys/class/hwmon}"
	for _h in "$_hroot"/hwmon*; do
		[ -r "${_h}/name" ] || continue
		if [ "$(cat "${_h}/name" 2>/dev/null)" = "rpi_volt" ]; then
			printf '%s\n' "$_h"
			return 0
		fi
	done
	return 1
}

# moldura_power_poll <rpi_volt_dir> <marker_file>
# Creates <marker_file> (sticky until reboot) when the firmware currently
# reports under-voltage. Returns 0 if under-voltage is active now.
moldura_power_poll() {
	_hdir="$1"
	_marker="$2"
	_alarm="$(cat "${_hdir}/in0_lcrit_alarm" 2>/dev/null || printf '0')"
	if [ "$_alarm" = "1" ]; then
		[ -e "$_marker" ] || : > "$_marker"
		return 0
	fi
	return 1
}
