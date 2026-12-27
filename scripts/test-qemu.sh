#!/bin/sh
set -eu

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

ARTIFACTS_DIR="${MOLDURA_ARTIFACTS_DIR:-$REPO_ROOT/test-artifacts}/qemu"
SHOTS_DIR="$ARTIFACTS_DIR/screenshots"
IMAGE_DIR="${MOLDURA_QEMU_IMAGE_DIR:-$REPO_ROOT/output/qemu/images}"
KERNEL="${MOLDURA_QEMU_KERNEL:-$IMAGE_DIR/Image}"
BASE_IMG="${MOLDURA_QEMU_IMAGE:-}"
HTTP_PORT="${MOLDURA_QEMU_HTTP_PORT:-8080}"
VNC_DISPLAY="${MOLDURA_QEMU_VNC_DISPLAY:-1}"
BOOT_TIMEOUT_SECS="${MOLDURA_BOOT_TIMEOUT_SECS:-90}"

if [ -z "$BASE_IMG" ]; then
    if [ -f "$IMAGE_DIR/disk.img" ]; then
        BASE_IMG="$IMAGE_DIR/disk.img"
    elif [ -f "$IMAGE_DIR/sdcard.img" ]; then
        BASE_IMG="$IMAGE_DIR/sdcard.img"
    fi
fi

for cmd in qemu-system-aarch64 qemu-img ffmpeg python3 curl jq; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required tool '$cmd' is not installed" >&2
        exit 1
    fi
done

if [ ! -f "$KERNEL" ] || [ -z "$BASE_IMG" ] || [ ! -f "$BASE_IMG" ]; then
    echo "error: QEMU image or kernel not found (kernel='$KERNEL', image='${BASE_IMG:-<none>}')." >&2
    echo "Run ./scripts/build-image.sh qemu first, or set MOLDURA_QEMU_KERNEL and MOLDURA_QEMU_IMAGE." >&2
    exit 1
fi

mkdir -p "$SHOTS_DIR"

TMP_ROOT="$(mktemp -d)"
FRAMES_DIR="$TMP_ROOT/frames"
QMP_SOCK="$TMP_ROOT/qmp.sock"
SERIAL_SOCK="$TMP_ROOT/serial.sock"
SERIAL_LOG="$TMP_ROOT/serial.log"
QEMU_PID=""
REC_PID=""

mkdir -p "$FRAMES_DIR"

cleanup() {
    set +e
    if [ -n "$REC_PID" ] && kill -0 "$REC_PID" 2>/dev/null; then
        kill "$REC_PID" 2>/dev/null || true
        wait "$REC_PID" 2>/dev/null || true
    fi
    if [ -n "$QEMU_PID" ] && kill -0 "$QEMU_PID" 2>/dev/null; then
        kill "$QEMU_PID" 2>/dev/null || true
        wait "$QEMU_PID" 2>/dev/null || true
    fi
    rm -rf "$TMP_ROOT"
}
trap cleanup EXIT INT TERM

log() {
    printf '[test-qemu] %s\n' "$1"
}

fail() {
    printf '[test-qemu] FAIL: %s\n' "$1" >&2
    if [ -s "$TMP_ROOT/qemu.stderr.log" ]; then
        printf '[test-qemu] QEMU stderr:\n' >&2
        tail -n 30 "$TMP_ROOT/qemu.stderr.log" >&2 || true
    fi
    if [ -f "$SERIAL_LOG" ]; then
        printf '[test-qemu] Last 30 lines of serial log:\n' >&2
        tail -n 30 "$SERIAL_LOG" >&2 || true
    fi
    exit 1
}

start_qemu() {
    _disk="$1"
    _fmt="${2:-qcow2}"

    rm -f "$QMP_SOCK" "$SERIAL_SOCK"
    : > "$SERIAL_LOG"

    qemu-system-aarch64 \
        -M virt -cpu cortex-a53 -m 1024 -smp 2 \
        -kernel "$KERNEL" \
        -append "root=/dev/vda4 rootwait ro console=ttyAMA0" \
        -drive "file=${_disk},if=none,format=${_fmt},id=hd0" \
        -device virtio-blk-pci,drive=hd0 \
        -device virtio-gpu-pci \
        -device virtio-tablet-pci \
        -device i6300esb \
        -netdev "user,id=net0,hostfwd=tcp::${HTTP_PORT}-:80" \
        -device virtio-net-pci,netdev=net0,romfile= \
        -qmp "unix:${QMP_SOCK},server,nowait" \
        -serial "unix:${SERIAL_SOCK},server,nowait" \
        -display none \
        -vnc ":${VNC_DISPLAY}" \
        >"$TMP_ROOT/qemu.stdout.log" 2>"$TMP_ROOT/qemu.stderr.log" &
    QEMU_PID=$!

    _tries=100
    while [ "$_tries" -gt 0 ]; do
        if ! kill -0 "$QEMU_PID" 2>/dev/null; then
            fail "QEMU exited unexpectedly during startup"
        fi
        if [ -S "$QMP_SOCK" ] && [ -S "$SERIAL_SOCK" ]; then
            if qmp_cmd '{"execute":"query-status"}' >/dev/null 2>&1; then
                return 0
            fi
        fi
        sleep 0.1
        _tries=$((_tries - 1))
    done
    fail "Timed out waiting for QEMU QMP/serial sockets"
}

qmp_cmd() {
    _payload="$1"
    python3 - "$QMP_SOCK" "$_payload" <<'PY'
import json, socket, sys, time

sock_path, payload = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(5.0)
s.connect(sock_path)
f = s.makefile("rwb", buffering=0)
f.readline()  # greeting
f.write(b'{"execute":"qmp_capabilities"}\n')
f.readline()
f.write(payload.encode("utf-8") + b"\n")
resp = f.readline().decode("utf-8", errors="replace").strip()
s.close()
print(resp)
PY
}

qmp_quit() {
    if [ -n "$QEMU_PID" ] && kill -0 "$QEMU_PID" 2>/dev/null; then
        qmp_cmd '{"execute":"quit"}' >/dev/null 2>&1 || true
        _w=30
        while [ "$_w" -gt 0 ] && kill -0 "$QEMU_PID" 2>/dev/null; do
            sleep 0.1
            _w=$((_w - 1))
        done
        if kill -0 "$QEMU_PID" 2>/dev/null; then
            kill -9 "$QEMU_PID" 2>/dev/null || true
        fi
        wait "$QEMU_PID" 2>/dev/null || true
    fi
    QEMU_PID=""
}

qmp_screendump() {
    _out_png="$1"
    _ppm="$TMP_ROOT/screendump.ppm"
    rm -f "$_ppm"
    qmp_cmd "{\"execute\":\"screendump\",\"arguments\":{\"filename\":\"${_ppm}\"}}" >/dev/null
    if [ ! -s "$_ppm" ]; then
        fail "QMP screendump did not produce $_ppm"
    fi
    ffmpeg -y -v error -i "$_ppm" "$_out_png"
    rm -f "$_ppm"
}

qmp_tap_center() {
    qmp_cmd '{"execute":"input-send-event","arguments":{"events":[{"type":"abs","data":{"axis":"x","value":16384}},{"type":"abs","data":{"axis":"y","value":16384}},{"type":"btn","data":{"down":true,"button":"left"}}]}}' >/dev/null
    sleep 0.1
    qmp_cmd '{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"down":false,"button":"left"}}]}}' >/dev/null
}

start_frame_capture() {
    rm -f "$FRAMES_DIR"/*.png
    (
        _idx=1
        while :; do
            _ppm="$TMP_ROOT/rec_frame.ppm"
            _png=$(printf '%s/frame_%05d.png' "$FRAMES_DIR" "$_idx")
            if qmp_cmd "{\"execute\":\"screendump\",\"arguments\":{\"filename\":\"${_ppm}\"}}" >/dev/null 2>&1 && [ -s "$_ppm" ]; then
                ffmpeg -y -v error -i "$_ppm" "$_png" >/dev/null 2>&1 || true
                rm -f "$_ppm"
                _idx=$((_idx + 1))
            fi
            sleep 0.5
        done
    ) &
    REC_PID=$!
}

stop_frame_capture_and_encode() {
    if [ -n "$REC_PID" ] && kill -0 "$REC_PID" 2>/dev/null; then
        kill "$REC_PID" 2>/dev/null || true
        wait "$REC_PID" 2>/dev/null || true
    fi
    REC_PID=""
    if ls "$FRAMES_DIR"/frame_*.png >/dev/null 2>&1; then
        ffmpeg -y -v error -framerate 2 -i "$FRAMES_DIR/frame_%05d.png" \
            -c:v libx264 -pix_fmt yuv420p "$ARTIFACTS_DIR/boot-and-slideshow.mp4"
    fi
}

serial_wait_login() {
    _timeout="${1:-$BOOT_TIMEOUT_SECS}"
    python3 - "$SERIAL_SOCK" "$SERIAL_LOG" "$_timeout" <<'PY'
import socket, sys, time

sock_path, log_path, timeout = sys.argv[1], sys.argv[2], float(sys.argv[3])
deadline = time.monotonic() + timeout
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(1.0)
while True:
    try:
        s.connect(sock_path)
        break
    except (ConnectionRefusedError, FileNotFoundError):
        if time.monotonic() >= deadline:
            s.close()
            sys.exit(1)
        time.sleep(0.1)
buf = b""
logged_in = False
with open(log_path, "ab") as logf:
    while time.monotonic() < deadline:
        try:
            chunk = s.recv(4096)
            if chunk:
                logf.write(chunk)
                logf.flush()
                buf += chunk
                if b"login:" in buf and not logged_in:
                    s.sendall(b"root\n")
                    logged_in = True
                if b"# " in buf:
                    s.close()
                    sys.exit(0)
        except socket.timeout:
            if not logged_in and time.monotonic() + 2 > deadline:
                s.sendall(b"\n")
        except OSError:
            break
s.close()
sys.exit(1)
PY
}

serial_exec() {
    _cmd="$1"
    python3 - "$SERIAL_SOCK" "$SERIAL_LOG" "$_cmd" <<'PY'
import re, socket, sys, time

sock_path, log_path, cmd = sys.argv[1], sys.argv[2], sys.argv[3]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(2.0)
s.connect(sock_path)
marker = "__MOLDURA_END__"
s.sendall(b"\n")
time.sleep(0.2)
full = f"echo __MOLDURA_BEGIN__; {cmd}; echo {marker}:$?\n".encode("utf-8")
s.sendall(full)

buf = b""
end_re = re.compile(rb"__MOLDURA_END__:(\d+)\r?\n")
deadline = time.monotonic() + 15.0
with open(log_path, "ab") as logf:
    while time.monotonic() < deadline:
        try:
            chunk = s.recv(4096)
            if chunk:
                logf.write(chunk)
                logf.flush()
                buf += chunk
                if end_re.search(buf):
                    break
        except socket.timeout:
            pass
s.close()
text = buf.decode("utf-8", errors="replace")
lines = [l.rstrip("\r") for l in text.splitlines()]
rc = 1
out = []
capture = False
end_line_re = re.compile(r"^__MOLDURA_END__:(\d+)$")
for line in lines:
    m = end_line_re.match(line.strip())
    if m:
        rc = int(m.group(1))
        break
    if capture:
        out.append(line)
    elif line.strip() == "__MOLDURA_BEGIN__":
        capture = True
print("\n".join(out))
sys.exit(rc)
PY
}

wait_for_http() {
    _url="$1"
    _timeout="${2:-$BOOT_TIMEOUT_SECS}"
    _deadline=$(( $(date +%s) + _timeout ))
    while [ "$(date +%s)" -le "$_deadline" ]; do
        if curl -sf "$_url" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# =============================================================================
# Scenario 1: Boot, first-boot grow, mounts, daemons, upload & screenshots
# =============================================================================
log "Scenario 1: Booting QEMU aarch64 with resized disk (online first-boot grow)..."
WORK1="$TMP_ROOT/work1.qcow2"
qemu-img create -f qcow2 -b "$BASE_IMG" -F raw "$WORK1" >/dev/null
qemu-img resize "$WORK1" +512M >/dev/null

BOOT_START=$(date +%s)
start_qemu "$WORK1" "qcow2"
start_frame_capture

serial_wait_login "$BOOT_TIMEOUT_SECS" || fail "Serial console did not reach shell"
wait_for_http "http://127.0.0.1:${HTTP_PORT}/api/status" "$BOOT_TIMEOUT_SECS" \
    || fail "HTTP /api/status did not become ready"

BOOT_SECS=$(( $(date +%s) - BOOT_START ))
log "Boot-to-ready time: ${BOOT_SECS}s (limit: ${BOOT_TIMEOUT_SECS}s)"
[ "$BOOT_SECS" -le "$BOOT_TIMEOUT_SECS" ] || fail "Boot took ${BOOT_SECS}s > ${BOOT_TIMEOUT_SECS}s"

log "Verifying mounts, unprivileged daemons, network.json, and grown /data..."
MOUNTS="$(serial_exec 'mount')"
printf '%s\n' "$MOUNTS" | grep -q ' on / type squashfs (.*ro' || fail "/ is not mounted ro squashfs"
printf '%s\n' "$MOUNTS" | grep -q ' on /data type ext4 (.*rw' || fail "/data is not mounted rw ext4"
printf '%s\n' "$MOUNTS" | grep -q ' on /boot type vfat (.*ro' || fail "/boot is not mounted ro vfat"

DISP_UID="$(serial_exec 'id -u moldura-display')"
# shellcheck disable=SC2016
serial_exec 'awk "/^Uid:/ {print \$2}" "/proc/$(cat /run/moldura/display.pid)/status"' | grep -qx "$DISP_UID" \
    || fail "moldura-display is not running as user moldura-display"
# shellcheck disable=SC2016
serial_exec 'grep -qx "moldura-display" "/proc/$(cat /run/moldura/display.pid)/comm"' \
    || fail "display.pid is not moldura-display"

WEB_UID="$(serial_exec 'id -u moldura-web')"
# shellcheck disable=SC2016
serial_exec 'awk "/^Uid:/ {print \$2}" "/proc/$(cat /run/moldura/web.pid)/status"' | grep -qx "$WEB_UID" \
    || fail "moldura-web is not running as user moldura-web"
# shellcheck disable=SC2016
serial_exec 'grep -qx "moldura-web" "/proc/$(cat /run/moldura/web.pid)/comm"' \
    || fail "web.pid is not moldura-web"

NET_JSON="$(serial_exec 'cat /run/moldura/network.json')"
printf '%s' "$NET_JSON" | jq -e '.state == "connected" and (.ip | length > 0)' >/dev/null \
    || fail "network.json did not report connected with IP: $NET_JSON"

serial_exec 'test -f /data/.grown' || fail "/data/.grown missing after first-boot grow"
DATA_KB="$(serial_exec "df -k /data | awk 'NR==2 {print \$2}'")"
[ "${DATA_KB:-0}" -gt 100000 ] || fail "/data size ${DATA_KB} KiB did not grow"

log "Capturing empty-state screenshot..."
qmp_screendump "$SHOTS_DIR/01-empty-state.png"

log "Uploading test photo and verifying live reload..."
ffmpeg -y -v error -f lavfi -i color=c=steelblue:s=800x480 -frames:v 1 "$TMP_ROOT/test-photo.jpg"
curl -sf -F "files=@$TMP_ROOT/test-photo.jpg" "http://127.0.0.1:${HTTP_PORT}/api/photos" | jq -e '.uploaded | length >= 1' >/dev/null \
    || fail "Photo upload failed"

PHOTO_COUNT="$(curl -sf "http://127.0.0.1:${HTTP_PORT}/api/photos" | jq 'length')"
[ "${PHOTO_COUNT:-0}" -ge 1 ] || fail "GET /api/photos returned $PHOTO_COUNT photos"

sleep 2
qmp_screendump "$SHOTS_DIR/02-photo-display.png"

qmp_tap_center
sleep 1
qmp_screendump "$SHOTS_DIR/03-after-input.png"

stop_frame_capture_and_encode

# =============================================================================
# Scenario 2: Hung-display respawn (kill -STOP)
# =============================================================================
log "Scenario 2: Testing hung-display respawn via kill -STOP..."
OLD_DISPLAY_PID="$(serial_exec 'cat /run/moldura/display.pid')"
[ -n "$OLD_DISPLAY_PID" ] || fail "Could not read /run/moldura/display.pid"
serial_exec "kill -STOP $OLD_DISPLAY_PID"

RESPAWNED=0
_tries=45
while [ "$_tries" -gt 0 ]; do
    NEW_DISPLAY_PID="$(serial_exec 'cat /run/moldura/display.pid 2>/dev/null || true')"
    if [ -n "$NEW_DISPLAY_PID" ] && [ "$NEW_DISPLAY_PID" != "$OLD_DISPLAY_PID" ]; then
        if serial_exec "kill -0 $NEW_DISPLAY_PID" >/dev/null 2>&1; then
            RESPAWNED=1
            break
        fi
    fi
    sleep 1
    _tries=$((_tries - 1))
done
[ "$RESPAWNED" -eq 1 ] || fail "moldura-display was not respawned after kill -STOP"
log "moldura-display respawned (old PID=$OLD_DISPLAY_PID, new PID=$NEW_DISPLAY_PID)"

# =============================================================================
# Scenario 3: Hard power-cut (QMP quit) mid-write + recovery
# =============================================================================
log "Scenario 3: Hard power-cut (QMP quit) mid-write and recovery..."
serial_exec 'printf "partial" > /data/.tmp/orphan-midwrite.tmp; sync'
qmp_quit

start_qemu "$WORK1" "qcow2"
serial_wait_login "$BOOT_TIMEOUT_SECS" || fail "Serial console failed after mid-write power-cut"
wait_for_http "http://127.0.0.1:${HTTP_PORT}/api/status" "$BOOT_TIMEOUT_SECS" \
    || fail "HTTP /api/status failed after mid-write power-cut"

DATA_STATUS="$(serial_exec 'cat /run/moldura/data-status')"
[ "$DATA_STATUS" = "ok" ] || fail "Expected data-status=ok after power-cut, got '$DATA_STATUS'"
serial_exec 'ls -A /data/.tmp | wc -l | grep -q "^0$"' || fail "/data/.tmp was not cleaned by recover_and_cleanup"

PHOTO_COUNT_AFTER="$(curl -sf "http://127.0.0.1:${HTTP_PORT}/api/photos" | jq 'length')"
[ "${PHOTO_COUNT_AFTER:-0}" -ge 1 ] || fail "Committed photo lost after power-cut"
qmp_quit

# =============================================================================
# Scenario 4: Hard power-cut during first-boot grow + convergence
# =============================================================================
log "Scenario 4: Hard power-cut during first-boot grow and convergence..."
WORK_GROW="$TMP_ROOT/work_grow.qcow2"
qemu-img create -f qcow2 -b "$BASE_IMG" -F raw "$WORK_GROW" >/dev/null
qemu-img resize "$WORK_GROW" +512M >/dev/null

start_qemu "$WORK_GROW" "qcow2"
sleep 6
qmp_quit

start_qemu "$WORK_GROW" "qcow2"
serial_wait_login "$BOOT_TIMEOUT_SECS" || fail "Serial console failed after grow power-cut"
wait_for_http "http://127.0.0.1:${HTTP_PORT}/api/status" "$BOOT_TIMEOUT_SECS" \
    || fail "HTTP /api/status failed after grow power-cut"

serial_exec 'test -f /data/.grown' || fail "/data/.grown missing after grow power-cut recovery"
GROW_KB="$(serial_exec "df -k /data | awk 'NR==2 {print \$2}'")"
[ "${GROW_KB:-0}" -gt 100000 ] || fail "/data size ${GROW_KB} KiB did not converge after grow power-cut"
qmp_quit

# =============================================================================
# Scenario 5: Ext4 superblock corruption (failed/readonly, no auto-format)
# =============================================================================
log "Scenario 5: Ext4 superblock corruption (no auto-format)..."
WORK_CORRUPT="$TMP_ROOT/work_corrupt.img"
cp "$BASE_IMG" "$WORK_CORRUPT"
python3 - "$WORK_CORRUPT" <<'PY'
import struct, sys

path = sys.argv[1]
with open(path, "r+b") as f:
    # GPT header is at LBA 1 (512 bytes)
    f.seek(512)
    hdr = f.read(92)
    sig, _, _, _, _, _, _, _, _, _, part_lba, num_parts, part_sz = struct.unpack("<8s4I4Q16sQII", hdr[:88])
    assert sig == b"EFI PART", f"Invalid GPT signature: {sig}"
    # Partition 6 (index 5) is MOLDURA_DATA
    f.seek(part_lba * 512 + 5 * part_sz)
    entry = f.read(part_sz)
    first_lba = struct.unpack("<Q", entry[32:40])[0]
    assert first_lba > 0, "Partition 6 first_lba is 0"
    # Zero primary superblock + group descriptors (first 64 KiB of partition)
    f.seek(first_lba * 512)
    f.write(b"\x00" * 65536)
PY

start_qemu "$WORK_CORRUPT" "raw"
serial_wait_login "$BOOT_TIMEOUT_SECS" || fail "Serial console failed during superblock corruption test"

CORRUPT_STATUS="$(serial_exec 'cat /run/moldura/data-status')"
case "$CORRUPT_STATUS" in
    failed|readonly)
        log "Verified data-status='$CORRUPT_STATUS' on corrupted superblock"
        ;;
    *)
        fail "Expected data-status failed or readonly, got '$CORRUPT_STATUS'"
        ;;
esac

if serial_exec 'mount | grep -q " on /data "'; then
    if [ "$CORRUPT_STATUS" = "failed" ]; then
        fail "/data should not be mounted when data-status=failed"
    fi
fi

sleep 3
qmp_screendump "$SHOTS_DIR/04-storage-error.png"
qmp_quit

log "All QEMU aarch64 full-OS virtualization tests PASSED!"
log "Screenshots: $SHOTS_DIR"
log "Recording:   $ARTIFACTS_DIR/boot-and-slideshow.mp4"
