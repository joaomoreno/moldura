#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

ARTIFACTS_DIR="${MOLDURA_ARTIFACTS_DIR:-$REPO_ROOT/test-artifacts}"
DISPLAY_SHOTS="$ARTIFACTS_DIR/screenshots/display"
WEB_SHOTS="$ARTIFACTS_DIR/screenshots/web"
RECORDINGS_DIR="$ARTIFACTS_DIR/recordings"

mkdir -p "$DISPLAY_SHOTS" "$WEB_SHOTS" "$RECORDINGS_DIR"

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
PIN_DATA_DIR="$TMP_ROOT/pin-data"
PIN_RUN_DIR="$TMP_ROOT/pin-run"
FIXTURE_DIR="$TMP_ROOT/fixtures"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$PIN_DATA_DIR" "$PIN_RUN_DIR" "$FIXTURE_DIR"

XVFB_PID=""
DISPLAY_PID=""
WEB_PID=""
PIN_WEB_PID=""

cleanup() {
    set +e
    for pid in "$DISPLAY_PID" "$WEB_PID" "$PIN_WEB_PID" "$XVFB_PID"; do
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
    for d in 99 98 97 96 95; do
        if [ ! -e "/tmp/.X${d}-lock" ] && [ ! -e "/tmp/.X11-unix/X${d}" ]; then
            echo ":$d"
            return 0
        fi
    done
    echo ":99"
}

wait_for_file() {
    local path="$1"
    local tries=100
    while [ "$tries" -gt 0 ]; do
        if [ -s "$path" ]; then
            return 0
        fi
        sleep 0.1
        tries=$((tries - 1))
    done
    echo "Timed out waiting for $path" >&2
    if [ -f "$TMP_ROOT/display.log" ]; then
        echo "=== display.log ===" >&2
        cat "$TMP_ROOT/display.log" >&2 || true
    fi
    return 1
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

wait_for_x11_check() {
    local dest="$1"
    shift
    local tries=30
    local out=""
    while [ "$tries" -gt 0 ]; do
        if ffmpeg -y -v error -f x11grab -draw_mouse 0 -video_size 800x480 -i "$DISP" -frames:v 1 "$dest" 2>/dev/null; then
            if out="$(python3 "$REPO_ROOT/tests/visual/check_png.py" "$@" 2>&1)"; then
                echo "$out"
                return 0
            fi
        fi
        sleep 0.2
        tries=$((tries - 1))
    done
    echo "$out" >&2
    if [ -f "$TMP_ROOT/display.log" ]; then
        echo "=== display.log ===" >&2
        cat "$TMP_ROOT/display.log" >&2 || true
    fi
    return 1
}

wait_for_live_check() {
    local dest="$1"
    shift
    local tries=50
    local out=""
    while [ "$tries" -gt 0 ]; do
        if [ -s "$LIVE_SHOT" ]; then
            cp "$LIVE_SHOT" "$dest"
            if out="$(python3 "$REPO_ROOT/tests/visual/check_png.py" "$@" 2>&1)"; then
                echo "$out"
                return 0
            fi
        fi
        sleep 0.1
        tries=$((tries - 1))
    done
    echo "$out" >&2
    if [ -f "$TMP_ROOT/display.log" ]; then
        echo "=== display.log ===" >&2
        cat "$TMP_ROOT/display.log" >&2 || true
    fi
    return 1
}

echo "==> Building moldura-web and moldura-display..."
(cd "$REPO_ROOT" && cargo build --bins)

DISPLAY_BIN="$CARGO_TARGET_DIR/debug/moldura-display"
WEB_BIN="$CARGO_TARGET_DIR/debug/moldura-web"

echo "==> Generating synthetic test images..."
ffmpeg -y -v error -f lavfi -i "testsrc=size=800x200:rate=1" -frames:v 1 "$FIXTURE_DIR/landscape.jpg"
ffmpeg -y -v error -f lavfi -i "testsrc=size=200x600:rate=1" -frames:v 1 "$FIXTURE_DIR/portrait.jpg"

printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"
printf 'ok\n' > "$PIN_RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$PIN_RUN_DIR/network.json"

DISP="$(pick_display)"
echo "==> Starting Xvfb on $DISP (800x480x24)..."
Xvfb "$DISP" -screen 0 800x480x24 -nolisten tcp >/dev/null 2>&1 &
XVFB_PID="$!"
export DISPLAY="$DISP"
export LIBGL_ALWAYS_SOFTWARE=1

sleep 0.5

LIVE_SHOT="$TMP_ROOT/live.png"
echo "==> Starting moldura-display (--desktop --size 800x480)..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_SCREENSHOT_PATH="$LIVE_SHOT" \
    "$DISPLAY_BIN" --desktop --size 800x480 --screenshot "$LIVE_SHOT" \
    >"$TMP_ROOT/display.log" 2>&1 &
DISPLAY_PID="$!"

wait_for_file "$LIVE_SHOT"
wait_for_live_check "$DISPLAY_SHOTS/01-empty-state.png" \
    center-non-black "$DISPLAY_SHOTS/01-empty-state.png"

WEB_PORT="${MOLDURA_VISUAL_PORT:-18080}"
PIN_PORT="${MOLDURA_VISUAL_PIN_PORT:-18081}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"
PIN_WEB_URL="http://127.0.0.1:${PIN_PORT}"

echo "==> Starting moldura-web on $WEB_URL..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

echo "==> Testing landscape letterbox..."
rm -f "$LIVE_SHOT"
curl -sf -F "files[]=@$FIXTURE_DIR/landscape.jpg" "$WEB_URL/api/photos" >/dev/null
wait_for_live_check "$DISPLAY_SHOTS/02-letterbox-landscape.png" \
    letterbox-landscape "$DISPLAY_SHOTS/02-letterbox-landscape.png"

echo "==> Testing portrait pillarbox..."
# Delete landscape photo first so portrait is the active photo.
photo_id="$(curl -sf "$WEB_URL/api/photos" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["id"])')"
rm -f "$LIVE_SHOT"
curl -sf -X DELETE "$WEB_URL/api/photos/$photo_id" >/dev/null
curl -sf -F "files[]=@$FIXTURE_DIR/portrait.jpg" "$WEB_URL/api/photos" >/dev/null
wait_for_live_check "$DISPLAY_SHOTS/03-letterbox-portrait.png" \
    letterbox-portrait "$DISPLAY_SHOTS/03-letterbox-portrait.png"

echo "==> Testing gallery grid (G key)..."
curl -sf -F "files[]=@$FIXTURE_DIR/landscape.jpg" "$WEB_URL/api/photos" >/dev/null
sleep 0.6
python3 "$REPO_ROOT/tests/visual/x11_helper.py" key g
sleep 0.6
wait_for_live_check "$DISPLAY_SHOTS/06-gallery-grid.png" \
    non-black "$DISPLAY_SHOTS/06-gallery-grid.png"
# Return to slideshow.
python3 "$REPO_ROOT/tests/visual/x11_helper.py" key g
sleep 0.4

echo "==> Testing night dimming..."
rm -f "$LIVE_SHOT"
curl -sf -X PUT -H "Content-Type: application/json" \
    -d '{"brightness_pct":25}' \
    "$WEB_URL/api/config" >/dev/null
wait_for_live_check "$DISPLAY_SHOTS/07-night-dimmed.png" \
    dimmed "$DISPLAY_SHOTS/03-letterbox-portrait.png" "$DISPLAY_SHOTS/07-night-dimmed.png"

echo "==> Testing status overlay (unconfigured network + readonly data)..."
rm -f "$LIVE_SHOT"
printf '{"state":"unconfigured","hostname":"moldura"}\n' > "$RUN_DIR/network.json"
printf 'readonly\n' > "$RUN_DIR/data-status"
wait_for_live_check "$DISPLAY_SHOTS/08-status-overlay.png" \
    banner "$DISPLAY_SHOTS/08-status-overlay.png"

echo "==> Testing screen-off (0% night brightness) and tap-to-wake..."
touch "$RUN_DIR/time-synced"
printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"
read -r win_start win_end < <(python3 -c '
import datetime as dt
now = dt.datetime.now(dt.timezone.utc)
s = (now - dt.timedelta(hours=1)).strftime("%H:%M")
e = (now + dt.timedelta(hours=1)).strftime("%H:%M")
print(s, e)
')
curl -sf -X PUT -H "Content-Type: application/json" \
    -d "{\"brightness_pct\":100,\"night_dim\":{\"enabled\":true,\"start_hhmm\":\"$win_start\",\"end_hhmm\":\"$win_end\",\"brightness_pct\":0},\"timezone\":\"UTC\"}" \
    "$WEB_URL/api/config" >/dev/null
wait_for_x11_check "$DISPLAY_SHOTS/09-screen-off.png" \
    black "$DISPLAY_SHOTS/09-screen-off.png"

rm -f "$LIVE_SHOT"
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240
wait_for_live_check "$DISPLAY_SHOTS/09-screen-woken.png" \
    non-black "$DISPLAY_SHOTS/09-screen-woken.png"

echo "==> Stopping moldura-display and resetting state for Playwright web E2E..."
kill "$DISPLAY_PID" 2>/dev/null || true
wait "$DISPLAY_PID" 2>/dev/null || true
DISPLAY_PID=""

for pid in $(curl -sf "$WEB_URL/api/photos" | python3 -c 'import json,sys; [print(p["id"]) for p in json.load(sys.stdin)]'); do
    curl -sf -X DELETE "$WEB_URL/api/photos/$pid" >/dev/null
done
curl -sf -X PUT -H "Content-Type: application/json" \
    -d '{"slideshow_interval_secs":10,"sort_order":"desc","brightness_pct":100,"night_dim":{"enabled":false,"start_hhmm":"22:00","end_hhmm":"07:00","brightness_pct":15},"timezone":"UTC"}' \
    "$WEB_URL/api/config" >/dev/null

echo "==> Starting PIN-protected moldura-web on $PIN_WEB_URL..."
MOLDURA_DATA_DIR="$PIN_DATA_DIR" \
MOLDURA_RUN_DIR="$PIN_RUN_DIR" \
MOLDURA_HTTP_PORT="$PIN_PORT" \
MOLDURA_ADMIN_PIN="2468" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/pin-web.log" 2>&1 &
PIN_WEB_PID="$!"
wait_for_http "$PIN_WEB_URL/api/session"

echo "==> Running Playwright visual & E2E tests..."
MOLDURA_WEB_URL="$WEB_URL" \
MOLDURA_PIN_WEB_URL="$PIN_WEB_URL" \
MOLDURA_ADMIN_PIN="2468" \
MOLDURA_ARTIFACTS_DIR="$ARTIFACTS_DIR" \
    npx --prefix "$REPO_ROOT/tests/visual" playwright test --config="$REPO_ROOT/tests/visual/playwright.config.mjs"

echo "==> Visual test suite passed!"
echo "Display screenshots: $DISPLAY_SHOTS"
echo "Web screenshots:     $WEB_SHOTS"
echo "Recordings:          $RECORDINGS_DIR"
