#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/dev/.cache/moldura-target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

ARTIFACTS_DIR="${MOLDURA_ARTIFACTS_DIR:-$REPO_ROOT/test-artifacts}"
RECORDINGS_DIR="$ARTIFACTS_DIR/recordings"
OUT_MP4="$RECORDINGS_DIR/moldura-display-walkthrough.mp4"
mkdir -p "$RECORDINGS_DIR"

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
FIXTURE_DIR="$TMP_ROOT/fixtures"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$FIXTURE_DIR"

XVFB_PID=""
DISPLAY_PID=""
WEB_PID=""
FFMPEG_PID=""

cleanup() {
    set +e
    if [ -n "$FFMPEG_PID" ] && kill -0 "$FFMPEG_PID" 2>/dev/null; then
        kill -INT "$FFMPEG_PID" 2>/dev/null || true
        wait "$FFMPEG_PID" 2>/dev/null || true
    fi
    for pid in "$DISPLAY_PID" "$WEB_PID" "$XVFB_PID"; do
        if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    rm -rf "$TMP_ROOT"
}
trap cleanup EXIT INT TERM

pick_display() {
    local d
    for d in 94 93 92 91 90; do
        if [ ! -e "/tmp/.X${d}-lock" ] && [ ! -e "/tmp/.X11-unix/X${d}" ]; then
            echo ":$d"
            return 0
        fi
    done
    echo ":94"
}

wait_for_http() {
    local url="$1"
    local tries=60
    while [ "$tries" -gt 0 ]; do
        if curl -sf "$url" >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.1
        tries=$((tries - 1))
    done
    echo "Timed out waiting for $url" >&2
    return 1
}

echo "==> Building moldura-web and moldura-display..."
(cd "$REPO_ROOT" && cargo build --bins)

DISPLAY_BIN="$CARGO_TARGET_DIR/debug/moldura-display"
WEB_BIN="$CARGO_TARGET_DIR/debug/moldura-web"

echo "==> Generating sample photos for demo recording..."
ffmpeg -y -v error -f lavfi -i "testsrc=size=800x480:rate=1" -frames:v 1 "$FIXTURE_DIR/photo1.jpg"
ffmpeg -y -v error -f lavfi -i "smptebars=size=480x720:rate=1" -frames:v 1 "$FIXTURE_DIR/photo2.jpg"
ffmpeg -y -v error -f lavfi -i "mandelbrot=size=800x480:rate=1" -frames:v 1 "$FIXTURE_DIR/photo3.jpg"

printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"

DISP="$(pick_display)"
echo "==> Starting Xvfb on $DISP (800x480x24)..."
Xvfb "$DISP" -screen 0 800x480x24 -nolisten tcp >/dev/null 2>&1 &
XVFB_PID="$!"
export DISPLAY="$DISP"
export LIBGL_ALWAYS_SOFTWARE=1
sleep 0.5

WEB_PORT="${MOLDURA_DEMO_PORT:-18082}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"

MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

curl -sf -X PUT -H "Content-Type: application/json" \
    -d '{"slideshow_interval_secs":3}' \
    "$WEB_URL/api/config" >/dev/null

MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
    "$DISPLAY_BIN" --desktop --size 800x480 --show-touches \
    >"$TMP_ROOT/display.log" 2>&1 &
DISPLAY_PID="$!"
sleep 1.0

echo "==> Recording screen walkthrough to $OUT_MP4..."
ffmpeg -y -v error -f x11grab -draw_mouse 0 -framerate 24 -video_size 800x480 -i "$DISP" \
    -c:v libx264 -pix_fmt yuv420p -preset ultrafast "$OUT_MP4" &
FFMPEG_PID="$!"

# 1. Empty state (~1.5s)
sleep 1.5

# 2. Upload photos via web API -> live reload into slideshow
curl -sf -F "files[]=@$FIXTURE_DIR/photo1.jpg" \
         -F "files[]=@$FIXTURE_DIR/photo2.jpg" \
         -F "files[]=@$FIXTURE_DIR/photo3.jpg" \
         "$WEB_URL/api/photos" >/dev/null
sleep 3.5

# 3. Swipe to next photo
python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 650 240 150 240
sleep 1.5

# 4. Open gallery (tap center), pause, tap a tile back to slideshow
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240
sleep 1.5
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 200 160
sleep 1.5

echo "==> Stopping recording..."
kill -INT "$FFMPEG_PID" 2>/dev/null || true
wait "$FFMPEG_PID" 2>/dev/null || true
FFMPEG_PID=""

test -s "$OUT_MP4"
echo "==> Recorded demo video: $OUT_MP4"
ls -lh "$OUT_MP4"
