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

# --- clock persistence (no RTC) -------------------------------------------
: > "$WORK/clock"
touch -d @1800000000 "$WORK/clock"
clock_restore_with_now() {
    (
        # shellcheck source=/dev/null
        . "${OVERLAY}/usr/lib/moldura/clock.sh"
        # shellcheck disable=SC2317,SC2329
        date() {
            case "$1" in
                +%s) printf '%s\n' "$_fake_now" ;;
                -s) printf '%s' "$2" > "$WORK/date-set" ;;
            esac
        }
        _fake_now="$1"
        rm -f "$WORK/date-set"
        moldura_clock_restore "$WORK/clock" 2>/dev/null
        cat "$WORK/date-set" 2>/dev/null || printf 'unchanged'
    )
}
check_eq "clock restored when behind saved time" "$(clock_restore_with_now 1000)" "@1800000000"
check_eq "clock left alone when ahead" "$(clock_restore_with_now 1900000000)" "unchanged"
check_eq "missing clock file is a no-op" "$(rm -f "$WORK/clock"; clock_restore_with_now 1000)" "unchanged"
: > "$WORK/clock2"
touch -d @1700000000 "$WORK/clock2"
(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/clock.sh"
    # shellcheck disable=SC2317,SC2329
    date() { printf '1000\n'; }
    moldura_clock_save "$WORK/clock2"
)
check_eq "clock save never moves backwards" "$(stat -c %Y "$WORK/clock2")" "1700000000"
(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/clock.sh"
    # shellcheck disable=SC2317,SC2329
    date() { printf '1700003600\n'; }
    moldura_clock_save "$WORK/clock2" 86400
)
check_eq "clock save skips flash write within min_advance_secs" "$(stat -c %Y "$WORK/clock2")" "1700000000"
(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/clock.sh"
    # shellcheck disable=SC2317,SC2329
    date() { printf '1700086400\n'; }
    moldura_clock_save "$WORK/clock2" 86400
)
check "clock save writes once min_advance_secs elapsed" test "$(stat -c %Y "$WORK/clock2")" -gt 1700000000
rm -f "$WORK/clock3"
(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/clock.sh"
    moldura_clock_save "$WORK/clock3" 86400
)
check "clock save creates missing marker even with min_advance_secs" test -f "$WORK/clock3"
check "e2fsck.conf tolerates the missing RTC" grep -q 'broken_system_clock = 1' "${OVERLAY}/etc/e2fsck.conf"

# --- under-voltage monitor ------------------------------------------------
mkdir -p "$WORK/hwmon/hwmon0" "$WORK/hwmon/hwmon1"
printf 'cpu_thermal\n' > "$WORK/hwmon/hwmon0/name"
printf 'rpi_volt\n' > "$WORK/hwmon/hwmon1/name"
printf '0\n' > "$WORK/hwmon/hwmon1/in0_lcrit_alarm"
# shellcheck source=/dev/null
. "${OVERLAY}/usr/lib/moldura/power.sh"
check_eq "rpi_volt hwmon found" "$(moldura_find_rpi_volt "$WORK/hwmon")" "$WORK/hwmon/hwmon1"
check "no rpi_volt on non-Pi" sh -c ". '${OVERLAY}/usr/lib/moldura/power.sh'; ! moldura_find_rpi_volt '$WORK/hwmon-none'"
if moldura_power_poll "$WORK/hwmon/hwmon1" "$WORK/undervoltage"; then not_ok "no alarm -> poll false"; else ok "no alarm -> poll false"; fi
check "no marker without alarm" test ! -e "$WORK/undervoltage"
printf '1\n' > "$WORK/hwmon/hwmon1/in0_lcrit_alarm"
check "alarm -> poll true" moldura_power_poll "$WORK/hwmon/hwmon1" "$WORK/undervoltage"
check "alarm creates marker" test -e "$WORK/undervoltage"
printf '0\n' > "$WORK/hwmon/hwmon1/in0_lcrit_alarm"
moldura_power_poll "$WORK/hwmon/hwmon1" "$WORK/undervoltage" || true
check "marker is sticky after alarm clears" test -e "$WORK/undervoltage"

# --- multi-network wifi.conf parsing & wpa_supplicant.conf generation -----
mkdir -p "$WORK/wifi"

# 1. Single legacy file with BOM, CRLF, comments, spaces
printf '\357\273\277# comment\r\nSSID=My Home WiFi\r\nPSK=secret123\r\nCOUNTRY= pt \r\n' > "$WORK/wifi/single.conf"
check_eq "single legacy wifi.conf loads" "$(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    load_wifi_conf "$WORK/wifi/single.conf"
    printf '%s|%s|%s|%s' "$WIFI_COUNT" "$WIFI_SSID" "$WIFI_PSK" "$WIFI_COUNTRY"
)" "1|My Home WiFi|secret123|pt"

# 2. Legacy out-of-order PSK before SSID
printf 'PSK=earlypass\nSSID=EarlyNet\nCOUNTRY=US\n' > "$WORK/wifi/ooo.conf"
check_eq "legacy PSK-before-SSID loads" "$(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    load_wifi_conf "$WORK/wifi/ooo.conf"
    printf '%s|%s|%s|%s' "$WIFI_COUNT" "$WIFI_SSID" "$WIFI_PSK" "$WIFI_COUNTRY"
)" "1|EarlyNet|earlypass|US"

# 3. Multiple networks: passphrase, 64-hex PSK, open trailing network, duplicate SSID in same file
HEX64="0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
cat > "$WORK/wifi/multi.conf" <<EOF
COUNTRY=GB

SSID=Home=Net
PSK=oldpass

SSID=HexNet
PSK=${HEX64}

SSID=Home=Net
PSK=new"pass\\1

SSID=OpenGuest
EOF
check_eq "multi wifi.conf parses deduplicated entries in order" "$(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    moldura_parse_wifi_confs "$WORK/wifi/multi.conf"
)" "$(printf 'C:GB\nN:3\nS:Home=Net\nP:new"pass\\1\nS:HexNet\nP:%s\nS:OpenGuest\nP:' "$HEX64")"

# 4. Merging boot + data: boot overrides duplicate SSID and country, preserves extra data networks
cat > "$WORK/wifi/boot.conf" <<'EOF'
COUNTRY=PT
SSID=SharedNet
PSK=bootpass123
SSID=BootOnly
PSK=bootonlypass
EOF
cat > "$WORK/wifi/data.conf" <<'EOF'
COUNTRY=US
SSID=SharedNet
PSK=datapass123
SSID=ParentsNet
PSK=parentspass
SSID=CafeOpen
EOF
check_eq "boot and data wifi.conf merge with boot precedence" "$(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    moldura_parse_wifi_confs "$WORK/wifi/boot.conf" "$WORK/wifi/data.conf"
)" "$(printf 'C:PT\nN:4\nS:SharedNet\nP:bootpass123\nS:BootOnly\nP:bootonlypass\nS:ParentsNet\nP:parentspass\nS:CafeOpen\nP:')"

# 5. Boot file with COUNTRY only still loads data networks with boot country
printf 'COUNTRY=DE\n' > "$WORK/wifi/boot-country-only.conf"
check_eq "boot country-only applies to data networks" "$(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    load_wifi_confs "$WORK/wifi/boot-country-only.conf" "$WORK/wifi/data.conf"
    printf '%s|%s|%s' "$WIFI_COUNT" "$WIFI_COUNTRY" "$WIFI_SSID"
)" "3|DE|SharedNet"

# 6. Empty / missing wifi.conf returns non-zero and fails wpa_supplicant generation
printf '# only comments\n' > "$WORK/wifi/empty.conf"
check "empty wifi.conf returns non-zero" sh -c ". '${OVERLAY}/usr/lib/moldura/conf.sh'; ! load_wifi_confs '$WORK/wifi/missing.conf' '$WORK/wifi/empty.conf'"
check "wpa_supplicant.conf not written when empty" sh -c ". '${OVERLAY}/usr/lib/moldura/conf.sh'; ! moldura_write_wpa_conf '$WORK/wifi/wpa-empty.conf' '$WORK/wifi/empty.conf' && test ! -e '$WORK/wifi/wpa-empty.conf'"

# 7. wpa_supplicant.conf generation: priorities, escaping, 64-hex unquoted PSK, open network
(
    # shellcheck source=/dev/null
    . "${OVERLAY}/usr/lib/moldura/conf.sh"
    # Force deterministic fallback path (no wpa_passphrase) to inspect exact escaping
    # shellcheck disable=SC2317,SC2329
    wpa_passphrase() { return 1; }
    moldura_write_wpa_conf "$WORK/wifi/wpa.conf" "$WORK/wifi/multi.conf"
)
check "wpa.conf has country=GB" grep -qx 'country=GB' "$WORK/wifi/wpa.conf"
check "wpa.conf escapes quotes and backslashes in psk" grep -qF 'psk="new\"pass\\1"' "$WORK/wifi/wpa.conf"
check "wpa.conf writes 64-hex psk unquoted" grep -qF "psk=${HEX64}" "$WORK/wifi/wpa.conf"
check "wpa.conf writes key_mgmt=NONE for trailing open network" grep -qF 'key_mgmt=NONE' "$WORK/wifi/wpa.conf"
check_eq "wpa.conf has 3 network blocks" "$(grep -c '^network={' "$WORK/wifi/wpa.conf")" "3"
check_eq "wpa.conf assigns descending priorities 3,2,1" "$(sed -n 's/^[[:space:]]*priority=//p' "$WORK/wifi/wpa.conf" | tr '\n' ',')" "3,2,1,"
check "no temp file left after wpa.conf write" test ! -e "$WORK/wifi/wpa.conf.tmp"

# 8. network-up end-to-end with stubbed tools: connects to 2nd configured network and records its actual SSID
mkdir -p "$WORK/net/bin" "$WORK/net/sys/wlan0" "$WORK/net/boot" "$WORK/net/data" "$WORK/net/run" "$WORK/net/pid"
cat > "$WORK/net/boot/wifi.conf" <<'EOF'
COUNTRY=PT
SSID=HomeNet
PSK=homepass123
EOF
cat > "$WORK/net/data/wifi.conf" <<'EOF'
SSID=ParentsNet
PSK=parentspass
EOF
cat > "$WORK/net/bin/ip" <<'EOF'
#!/bin/sh
if [ "${1:-}" = "-4" ]; then
    printf '3: wlan0    inet 192.168.50.25/24 brd 192.168.50.255 scope global wlan0\n'
fi
exit 0
EOF
cat > "$WORK/net/bin/iw" <<'EOF'
#!/bin/sh
exit 0
EOF
cat > "$WORK/net/bin/wpa_supplicant" <<'EOF'
#!/bin/sh
exit 0
EOF
cat > "$WORK/net/bin/wpa_cli" <<'EOF'
#!/bin/sh
printf 'wpa_state=COMPLETED\nssid=ParentsNet\n'
EOF
cat > "$WORK/net/bin/udhcpc" <<'EOF'
#!/bin/sh
exit 0
EOF
cat > "$WORK/net/bin/chronyc" <<'EOF'
#!/bin/sh
exit 1
EOF
cat > "$WORK/net/bin/ntpd" <<'EOF'
#!/bin/sh
exit 1
EOF
chmod +x "$WORK/net/bin/"*
PATH="$WORK/net/bin:$PATH" \
MOLDURA_CONF_LIB="${OVERLAY}/usr/lib/moldura/conf.sh" \
MOLDURA_BOOT_DIR="$WORK/net/boot" \
MOLDURA_DATA_DIR="$WORK/net/data" \
MOLDURA_RUN_DIR="$WORK/net/run" \
MOLDURA_SYS_NET_DIR="$WORK/net/sys" \
MOLDURA_PID_DIR="$WORK/net/pid" \
MOLDURA_WPA_CONF="$WORK/net/wpa_supplicant.conf" \
MOLDURA_WIFI_WATCH=0 \
    "${OVERLAY}/usr/libexec/moldura/network-up"
check "network-up generated wpa_supplicant.conf with both networks" \
    sh -c "grep -q 'ssid=\"HomeNet\"' '$WORK/net/wpa_supplicant.conf' && grep -q 'ssid=\"ParentsNet\"' '$WORK/net/wpa_supplicant.conf'"
check "network-up records actual associated SSID (ParentsNet) in network.json" \
    grep -q '"ssid":"ParentsNet"' "$WORK/net/run/network.json"
check "network-up records connected IP in network.json" \
    grep -q '"ip":"192.168.50.25"' "$WORK/net/run/network.json"

# --- kernel config checker ------------------------------------------------
printf 'CONFIG_A=y\nCONFIG_B=y|m\n' > "$WORK/req.config"
printf 'CONFIG_A=y\nCONFIG_B=m\n' > "$WORK/good.config"
printf 'CONFIG_A=m\n# CONFIG_B is not set\n' > "$WORK/bad.config"
check "kernel config check passes" "${SCRIPT_DIR}/check-kernel-config.sh" "$WORK/req.config" "$WORK/good.config"
check "kernel config check catches dropped symbols" sh -c "! '${SCRIPT_DIR}/check-kernel-config.sh' '$WORK/req.config' '$WORK/bad.config' 2>/dev/null"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
