#!/bin/sh
# Safe KEY=VALUE parser for /boot/moldura.conf and wifi.conf.
# Never sources config files; tolerates UTF-8 BOM and CRLF line endings.

moldura_conf_log() {
	printf 'moldura-conf: %s\n' "$1" >&2
}

moldura_strip_line() {
	_line="$1"
	_bom=$(printf '\357\273\277')
	_cr=$(printf '\r')
	_line="${_line#"$_bom"}"
	_line="${_line%"$_cr"}"
	printf '%s' "$_line"
}

moldura_trim_ws() {
	_s="$1"
	while :; do
		case "$_s" in
			" "*|"	"*)
				_s="${_s#[ 	]}"
				;;
			*)
				break
				;;
		esac
	done
	while :; do
		case "$_s" in
			*" "|*"	")
				_s="${_s%[ 	]}"
				;;
			*)
				break
				;;
		esac
	done
	printf '%s' "$_s"
}

moldura_valid_hostname() {
	_h="$1"
	[ -n "$_h" ] || return 1
	[ "${#_h}" -le 63 ] || return 1
	case "$_h" in
		-*|*-) return 1 ;;
	esac
	case "$_h" in
		*[!a-zA-Z0-9-]*) return 1 ;;
	esac
	return 0
}

moldura_valid_resolution() {
	case "$1" in
		native|NATIVE) return 0 ;;
	esac
	_res_w="${1%%[xX]*}"
	_res_h="${1#*[xX]}"
	[ "$_res_w" != "$1" ] || return 1
	case "$_res_w" in ''|*[!0-9]*) return 1 ;; esac
	case "$_res_h" in ''|*[!0-9]*) return 1 ;; esac
	[ "$_res_w" -gt 0 ] && [ "$_res_h" -gt 0 ]
}

load_moldura_conf() {
	_conf_file="${1:-/boot/moldura.conf}"

	MOLDURA_HOSTNAME="moldura"
	MOLDURA_ROTATION="0"
	unset MOLDURA_ADMIN_PIN
	unset MOLDURA_UPDATE_URL
	unset MOLDURA_MAX_RESOLUTION

	if [ -r "$_conf_file" ]; then
		_bom=$(printf '\357\273\277')
		_cr=$(printf '\r')
		_first_line=1
		while IFS= read -r _raw || [ -n "$_raw" ]; do
			if [ "$_first_line" -eq 1 ]; then
				_raw="${_raw#"$_bom"}"
				_first_line=0
			fi
			_raw="${_raw%"$_cr"}"
			_trimmed=$(moldura_trim_ws "$_raw")

			case "$_trimmed" in
				""|"#"*)
					continue
					;;
				*=*)
					_key=$(moldura_trim_ws "${_trimmed%%=*}")
					_val="${_trimmed#*=}"
					;;
				*)
					moldura_conf_log "ignoring malformed line in $_conf_file"
					continue
					;;
			esac

			case "$_key" in
				HOSTNAME)
					_val=$(moldura_trim_ws "$_val")
					if moldura_valid_hostname "$_val"; then
						MOLDURA_HOSTNAME="$_val"
					else
						moldura_conf_log "invalid HOSTNAME; using default '$MOLDURA_HOSTNAME'"
					fi
					;;
				ROTATION)
					_val=$(moldura_trim_ws "$_val")
					case "$_val" in
						0|90|180|270)
							MOLDURA_ROTATION="$_val"
							;;
						*)
							moldura_conf_log "invalid ROTATION '$_val'; using default '$MOLDURA_ROTATION'"
							;;
					esac
					;;
				ADMIN_PIN)
					if [ -n "$_val" ]; then
						MOLDURA_ADMIN_PIN="$_val"
						export MOLDURA_ADMIN_PIN
					fi
					;;
				UPDATE_URL)
					_val=$(moldura_trim_ws "$_val")
					if [ -n "$_val" ]; then
						MOLDURA_UPDATE_URL="$_val"
						export MOLDURA_UPDATE_URL
					fi
					;;
				MAX_RESOLUTION)
					_val=$(moldura_trim_ws "$_val")
					if [ -z "$_val" ]; then
						:
					elif moldura_valid_resolution "$_val"; then
						MOLDURA_MAX_RESOLUTION="$_val"
						export MOLDURA_MAX_RESOLUTION
					else
						moldura_conf_log "invalid MAX_RESOLUTION '$_val'; using default"
					fi
					;;
				*)
					moldura_conf_log "ignoring unknown key '$_key'"
					;;
			esac
		done < "$_conf_file"
	fi

	export MOLDURA_HOSTNAME MOLDURA_ROTATION
}

load_wifi_conf() {
	_wifi_file="$1"
	WIFI_SSID=""
	WIFI_PSK=""
	WIFI_COUNTRY=""

	[ -r "$_wifi_file" ] || return 1

	_bom=$(printf '\357\273\277')
	_cr=$(printf '\r')
	_first_line=1
	while IFS= read -r _raw || [ -n "$_raw" ]; do
		if [ "$_first_line" -eq 1 ]; then
			_raw="${_raw#"$_bom"}"
			_first_line=0
		fi
		_raw="${_raw%"$_cr"}"
		_trimmed=$(moldura_trim_ws "$_raw")

		case "$_trimmed" in
			""|"#"*)
				continue
				;;
			*=*)
				_key=$(moldura_trim_ws "${_trimmed%%=*}")
				_val="${_trimmed#*=}"
				;;
			*)
				continue
				;;
		esac

		case "$_key" in
			SSID)
				WIFI_SSID="$_val"
				;;
			PSK)
				WIFI_PSK="$_val"
				;;
			COUNTRY)
				WIFI_COUNTRY=$(moldura_trim_ws "$_val")
				;;
			*)
				moldura_conf_log "ignoring unknown wifi.conf key '$_key'"
				;;
		esac
	done < "$_wifi_file"

	export WIFI_SSID WIFI_PSK WIFI_COUNTRY
	[ -n "$WIFI_SSID" ]
}
