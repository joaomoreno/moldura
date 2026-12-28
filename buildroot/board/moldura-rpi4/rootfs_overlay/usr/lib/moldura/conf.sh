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

# Parse one or more wifi.conf files in precedence order (highest precedence first,
# e.g. /boot/wifi.conf then /data/wifi.conf).
# Emits a prefixed line-oriented stream to stdout:
#   Line 1: C:<effective COUNTRY> (may be empty after C:)
#   Line 2: N:<merged network count>
#   Following pairs: S:<ssid> and P:<psk> (highest priority first)
# Within a single file, duplicate SSIDs update in place (last wins).
# Across files, earlier files override duplicate SSIDs and COUNTRY from later files.
moldura_parse_wifi_confs() {
	_has_file=0
	for _f in "$@"; do
		if [ -r "$_f" ] && [ -s "$_f" ]; then
			_has_file=1
		fi
	done

	if [ "$_has_file" -eq 0 ]; then
		printf 'C:\nN:0\n'
		return 0
	fi

	# Build positional args of only readable non-empty files so awk sees FNR==1 per file.
	_arg_count=$#
	_i=0
	while [ "$_i" -lt "$_arg_count" ]; do
		_f="$1"
		shift
		if [ -r "$_f" ] && [ -s "$_f" ]; then
			set -- "$@" "$_f"
		fi
		_i=$((_i + 1))
	done

	awk '
		function flush_entry() {
			if (cur_has && cur_ssid != "") {
				if (cur_ssid in f_idx) {
					f_psk[f_idx[cur_ssid]] = cur_psk
				} else {
					fn++
					f_ssid[fn] = cur_ssid
					f_psk[fn] = cur_psk
					f_idx[cur_ssid] = fn
				}
			}
			cur_has = 0
			cur_ssid = ""
			cur_psk = ""
		}
		function flush_file(    i, s) {
			flush_entry()
			if (country == "" && file_country != "") {
				country = file_country
			}
			for (i = 1; i <= fn; i++) {
				s = f_ssid[i]
				if (!(s in global_idx)) {
					n_out++
					out_ssid[n_out] = s
					out_psk[n_out] = f_psk[i]
					global_idx[s] = n_out
				}
			}
			delete f_ssid
			delete f_psk
			delete f_idx
			fn = 0
			pending_psk = ""
			file_country = ""
		}
		BEGIN {
			country = ""
			n_out = 0
			files_seen = 0
			fn = 0
			cur_has = 0
			cur_ssid = ""
			cur_psk = ""
			pending_psk = ""
			file_country = ""
		}
		{
			line = $0
			if (FNR == 1) {
				if (files_seen > 0) {
					flush_file()
				}
				files_seen++
				sub(/^\357\273\277/, "", line)
			}
			sub(/\r$/, "", line)

			lead = line
			sub(/^[ \t]+/, "", lead)
			if (lead == "" || substr(lead, 1, 1) == "#") {
				next
			}

			eq = index(lead, "=")
			if (eq == 0) {
				next
			}

			key = substr(lead, 1, eq - 1)
			sub(/[ \t]+$/, "", key)
			val = substr(lead, eq + 1)

			if (key == "SSID") {
				if (cur_has) {
					flush_entry()
				}
				if (val != "") {
					cur_has = 1
					cur_ssid = val
					cur_psk = pending_psk
					pending_psk = ""
				} else {
					cur_has = 0
					cur_ssid = ""
					cur_psk = ""
					pending_psk = ""
				}
			} else if (key == "PSK") {
				if (cur_has) {
					cur_psk = val
				} else if (fn == 0) {
					pending_psk = val
				}
			} else if (key == "COUNTRY") {
				sub(/^[ \t]+/, "", val)
				sub(/[ \t]+$/, "", val)
				if (val != "") {
					file_country = val
				}
			} else {
				printf "moldura-conf: ignoring unknown wifi.conf key '\''%s'\''\n", key > "/dev/stderr"
			}
		}
		END {
			if (files_seen > 0) {
				flush_file()
			}
			print "C:" country
			print "N:" n_out
			for (i = 1; i <= n_out; i++) {
				print "S:" out_ssid[i]
				print "P:" out_psk[i]
			}
		}
	' "$@"
}

load_wifi_confs() {
	WIFI_SSID=""
	WIFI_PSK=""
	WIFI_COUNTRY=""
	WIFI_COUNT=0

	_parsed=$(moldura_parse_wifi_confs "$@") || return 1
	_line_no=0
	while IFS= read -r _pline; do
		_line_no=$((_line_no + 1))
		case "$_line_no" in
			1) WIFI_COUNTRY="${_pline#C:}" ;;
			2) WIFI_COUNT="${_pline#N:}" ;;
			3) WIFI_SSID="${_pline#S:}" ;;
			4) WIFI_PSK="${_pline#P:}"; break ;;
		esac
	done <<EOF
$_parsed
EOF

	case "${WIFI_COUNT:-0}" in
		''|*[!0-9]*) WIFI_COUNT=0 ;;
	esac

	export WIFI_SSID WIFI_PSK WIFI_COUNTRY WIFI_COUNT
	[ "$WIFI_COUNT" -gt 0 ]
}

load_wifi_conf() {
	_wifi_file="$1"
	if [ ! -r "$_wifi_file" ]; then
		WIFI_SSID=""
		WIFI_PSK=""
		WIFI_COUNTRY=""
		WIFI_COUNT=0
		export WIFI_SSID WIFI_PSK WIFI_COUNTRY WIFI_COUNT
		return 1
	fi
	load_wifi_confs "$_wifi_file"
}

moldura_wpa_escape() {
	printf '%s\n' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

moldura_is_hex64() {
	case "$1" in
		*[!0-9a-fA-F]*) return 1 ;;
	esac
	[ "${#1}" -eq 64 ]
}

moldura_write_wpa_network_block() {
	_w_ssid="$1"
	_w_psk="$2"
	_w_prio="$3"
	_w_esc_ssid=$(moldura_wpa_escape "$_w_ssid")

	if [ -z "$_w_psk" ]; then
		printf 'network={\n\tssid="%s"\n\tkey_mgmt=NONE\n\tpriority=%d\n}\n' "$_w_esc_ssid" "$_w_prio"
	elif moldura_is_hex64 "$_w_psk"; then
		printf 'network={\n\tssid="%s"\n\tpsk=%s\n\tpriority=%d\n}\n' "$_w_esc_ssid" "$_w_psk" "$_w_prio"
	else
		_w_hashed=""
		if command -v wpa_passphrase >/dev/null 2>&1; then
			_w_hashed=$(wpa_passphrase "$_w_ssid" "$_w_psk" 2>/dev/null | sed -n 's/^[[:space:]]*psk=//p' | head -n 1)
		fi
		if [ -n "$_w_hashed" ] && moldura_is_hex64 "$_w_hashed"; then
			printf 'network={\n\tssid="%s"\n\tpsk=%s\n\tpriority=%d\n}\n' "$_w_esc_ssid" "$_w_hashed" "$_w_prio"
		else
			_w_esc_psk=$(moldura_wpa_escape "$_w_psk")
			printf 'network={\n\tssid="%s"\n\tpsk="%s"\n\tpriority=%d\n}\n' "$_w_esc_ssid" "$_w_esc_psk" "$_w_prio"
		fi
	fi
}

# Generates a wpa_supplicant.conf at <out_file> from one or more wifi.conf files
# in precedence order. Higher-precedence/earlier entries receive higher priority.
# Returns 0 if at least one network was written, 1 otherwise.
moldura_write_wpa_conf() {
	_wpa_out="$1"
	shift

	_wpa_parsed=$(moldura_parse_wifi_confs "$@") || return 1
	_wpa_tmp="${_wpa_out}.tmp"

	_wpa_rc=0
	(
		umask 077
		{
			IFS= read -r _wpa_country_line || _wpa_country_line="C:"
			IFS= read -r _wpa_count_line || _wpa_count_line="N:0"
			_wpa_country="${_wpa_country_line#C:}"
			_wpa_count="${_wpa_count_line#N:}"
			case "$_wpa_count" in
				''|*[!0-9]*) _wpa_count=0 ;;
			esac
			if [ "$_wpa_count" -le 0 ]; then
				exit 1
			fi

			printf 'ctrl_interface=/run/wpa_supplicant\n'
			printf 'update_config=0\n'
			if [ -n "$_wpa_country" ]; then
				printf 'country=%s\n' "$_wpa_country"
			fi

			_wpa_prio="$_wpa_count"
			while [ "$_wpa_prio" -gt 0 ] && IFS= read -r _wpa_ssid_line && IFS= read -r _wpa_psk_line; do
				_wpa_ssid="${_wpa_ssid_line#S:}"
				_wpa_psk="${_wpa_psk_line#P:}"
				moldura_write_wpa_network_block "$_wpa_ssid" "$_wpa_psk" "$_wpa_prio"
				_wpa_prio=$((_wpa_prio - 1))
			done
		} > "$_wpa_tmp"
	) <<EOF || _wpa_rc=$?
$_wpa_parsed
EOF

	if [ "$_wpa_rc" -ne 0 ]; then
		rm -f "$_wpa_tmp"
		return 1
	fi

	mv -f "$_wpa_tmp" "$_wpa_out"
	return 0
}
