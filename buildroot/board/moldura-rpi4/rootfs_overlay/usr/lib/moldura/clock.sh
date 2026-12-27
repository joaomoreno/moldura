#!/bin/sh
# Clock persistence for a board without an RTC (Raspberry Pi 4).
#
# The kernel starts at 1970 on every boot until NTP syncs, and frames on
# LAN-only/offline networks may never sync. Keeping the last known wall-clock
# time in the mtime of a marker file on /data lets the clock only move forward.

# moldura_clock_restore <marker_file>
# If the marker's mtime is ahead of the current clock, step the clock to it.
moldura_clock_restore() {
	_cfile="$1"
	[ -f "$_cfile" ] || return 0
	_saved="$(stat -c %Y "$_cfile" 2>/dev/null)" || return 0
	_now="$(date +%s)"
	case "$_saved" in ''|*[!0-9]*) return 0 ;; esac
	if [ "$_saved" -gt "$_now" ]; then
		date -s "@${_saved}" >/dev/null 2>&1 || return 1
		printf 'moldura-clock: restored clock to %s (was %s)\n' "$_saved" "$_now" >&2
	fi
	return 0
}

# moldura_clock_save <marker_file>
# Record the current time, but never move the saved time backwards (e.g. when
# called before NTP sync on a clock that restarted at 1970).
moldura_clock_save() {
	_cfile="$1"
	_now="$(date +%s)"
	if [ -f "$_cfile" ]; then
		_saved="$(stat -c %Y "$_cfile" 2>/dev/null || printf '0')"
		case "$_saved" in ''|*[!0-9]*) _saved=0 ;; esac
		[ "$_now" -gt "$_saved" ] || return 0
	fi
	touch "$_cfile" 2>/dev/null
}
