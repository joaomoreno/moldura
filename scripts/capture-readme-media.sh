#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/dev/.cache/moldura-target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

MEDIA_DIR="${MOLDURA_MEDIA_DIR:-$REPO_ROOT/docs/media}"
mkdir -p "$MEDIA_DIR"

OUT_MP4="$MEDIA_DIR/moldura-e2e-demo.mp4"
OUT_GIF="$MEDIA_DIR/moldura-e2e-demo.gif"

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
STOCK_DIR="$TMP_ROOT/stock"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$STOCK_DIR"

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
    for d in 96 95 94 93 92; do
        if [ ! -e "/tmp/.X${d}-lock" ] && [ ! -e "/tmp/.X11-unix/X${d}" ]; then
            echo ":$d"
            return 0
        fi
    done
    echo ":96"
}

wait_for_http() {
    local url="$1"
    local tries=80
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

echo "==> Building release binaries (moldura-web, moldura-display)..."
(cd "$REPO_ROOT" && cargo build --release --bins)

DISPLAY_BIN="$CARGO_TARGET_DIR/release/moldura-display"
WEB_BIN="$CARGO_TARGET_DIR/release/moldura-web"

echo "==> Fetching 8 scenic stock photographs (with synthetic fallback if offline)..."
fetch_stock() {
    local url="$1"
    local out="$2"
    local fallback_filter="$3"
    if ! curl -fsSL --max-time 15 "$url" -o "$out" 2>/dev/null; then
        ffmpeg -y -v error -f lavfi -i "$fallback_filter" -frames:v 1 "$out"
    fi
}

fetch_stock "https://picsum.photos/id/10/1600/1067.jpg" "$STOCK_DIR/01.jpg" "testsrc=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/15/1600/1067.jpg" "$STOCK_DIR/02.jpg" "mandelbrot=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/29/1600/1067.jpg" "$STOCK_DIR/03.jpg" "smptebars=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/42/1067/1600.jpg" "$STOCK_DIR/04.jpg" "testsrc2=size=800x1200:rate=1"
fetch_stock "https://picsum.photos/id/28/1600/1067.jpg" "$STOCK_DIR/05.jpg" "rgbtestsrc=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/11/1600/1067.jpg" "$STOCK_DIR/06.jpg" "testsrc=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/16/1600/1067.jpg" "$STOCK_DIR/07.jpg" "mandelbrot=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/27/1600/1067.jpg" "$STOCK_DIR/08.jpg" "smptebars=size=1200x800:rate=1"

printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"

WEB_PORT="${MOLDURA_README_PORT:-18084}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"

echo "==> Starting moldura-web on $WEB_URL..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

curl -sf -X PUT -H "Host: localhost" -H "Content-Type: application/json" \
    -d '{"slideshow_interval_secs":3,"sort_order":"asc"}' \
    "$WEB_URL/api/config" >/dev/null

DISP="$(pick_display)"
echo "==> Starting Xvfb on $DISP (800x480x24)..."
Xvfb "$DISP" -screen 0 800x480x24 -nolisten tcp >/dev/null 2>&1 &
XVFB_PID="$!"
export DISPLAY="$DISP"
export LIBGL_ALWAYS_SOFTWARE=1
sleep 0.5

echo "==> Starting moldura-display --desktop --size 800x480 --show-touches..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
    "$DISPLAY_BIN" --desktop --size 800x480 --show-touches \
    >"$TMP_ROOT/display.log" 2>&1 &
DISPLAY_PID="$!"
sleep 1.2

echo "==> Capturing empty-state display screenshot..."
ffmpeg -y -v error -f x11grab -draw_mouse 0 -video_size 800x480 -i "$DISP" -frames:v 1 \
    "$MEDIA_DIR/display-empty.png"

echo "==> Recording 30 FPS E2E walkthrough with touch indicators to $OUT_MP4..."
ffmpeg -y -v error -f x11grab -draw_mouse 0 -framerate 30 -video_size 800x480 -i "$DISP" \
    -c:v libx264 -crf 23 -pix_fmt yuv420p -movflags +faststart "$OUT_MP4" &
FFMPEG_PID="$!"

# 1. Hold empty state
sleep 1.4

# 2. Upload all 8 scenic photos with deterministic timestamps -> live reload into Photo 1
base_ms=1704067200000
curl_args=(-sf -H "Host: localhost")
for idx in 1 2 3 4 5 6 7 8; do
    p=$(printf "%s/%02d.jpg" "$STOCK_DIR" "$idx")
    ts_ms=$((base_ms + idx * 1000))
    curl_args+=(-F "files[]=@${p}" -F "last_modified[]=${ts_ms}")
done
curl "${curl_args[@]}" "$WEB_URL/api/photos" >/dev/null
sleep 1.8

# 3. Wait for automatic crossfade transition to Photo 2
sleep 3.0

# 4. Touch swipe left -> Photo 3
python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 680 240 120 240 28 18
sleep 1.6

# 5. Touch swipe right -> Photo 2
python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 120 240 680 240 28 18
sleep 1.6

# 6. Tap center to open touch thumbnail gallery
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240 120
sleep 1.5

# 7. Vertical touch scroll up in gallery
python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 400 400 400 110 24 18
sleep 1.6

# 8. Tap a gallery thumbnail tile to open full-screen photo
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 540 220 120
sleep 1.8

echo "==> Stopping recording..."
kill -INT "$FFMPEG_PID" 2>/dev/null || true
wait "$FFMPEG_PID" 2>/dev/null || true
FFMPEG_PID=""

echo "==> Capturing clean slideshow and gallery display screenshots..."
sleep 0.6
ffmpeg -y -v error -f x11grab -draw_mouse 0 -video_size 800x480 -i "$DISP" -frames:v 1 \
    "$MEDIA_DIR/display-slideshow.png"

python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240 120
sleep 0.8
ffmpeg -y -v error -f x11grab -draw_mouse 0 -video_size 800x480 -i "$DISP" -frames:v 1 \
    "$MEDIA_DIR/display-gallery.png"

echo "==> Generating inline animated GIF ($OUT_GIF)..."
PALETTE="$TMP_ROOT/palette.png"
ffmpeg -y -v error -i "$OUT_MP4" \
    -vf "fps=15,scale=640:-1:flags=lanczos,palettegen=stats_mode=diff" \
    "$PALETTE"
ffmpeg -y -v error -i "$OUT_MP4" -i "$PALETTE" \
    -lavfi "fps=15,scale=640:-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=3" \
    "$OUT_GIF"

gif_bytes="$(wc -c < "$OUT_GIF")"
if [ "$gif_bytes" -gt 5242880 ]; then
    echo "==> GIF is ${gif_bytes} bytes (> 5 MB); re-encoding at 12 fps / 560px..."
    ffmpeg -y -v error -i "$OUT_MP4" \
        -vf "fps=12,scale=560:-1:flags=lanczos,palettegen=stats_mode=diff" \
        "$PALETTE"
    ffmpeg -y -v error -i "$OUT_MP4" -i "$PALETTE" \
        -lavfi "fps=12,scale=560:-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=3" \
        "$OUT_GIF"
fi

echo "==> Capturing Web Companion screenshots via Playwright..."
cat > "$TMP_ROOT/capture_web.cjs" <<'EOF'
const path = require("node:path");
const { chromium } = require("playwright");

(async () => {
  const webUrl = process.env.WEB_URL;
  const mediaDir = process.env.MEDIA_DIR;

  const browser = await chromium.launch();
  try {
    // Mobile (375x812)
    const mobCtx = await browser.newContext({ viewport: { width: 375, height: 812 } });
    const mobPage = await mobCtx.newPage();
    await mobPage.goto(webUrl, { waitUntil: "networkidle" });
    await mobPage.waitForSelector("#gallery-grid .photo-tile");
    await mobPage.screenshot({ path: path.join(mediaDir, "web-mobile-gallery.png") });

    await mobPage.locator('.tab[data-tab="settings"]').click();
    await mobPage.waitForSelector("#tab-settings:not([hidden])");
    await mobPage.screenshot({ path: path.join(mediaDir, "web-mobile-settings.png") });
    await mobCtx.close();

    // Desktop (1280x800)
    const deskCtx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const deskPage = await deskCtx.newPage();
    await deskPage.goto(webUrl, { waitUntil: "networkidle" });
    await deskPage.waitForSelector("#gallery-grid .photo-tile");
    await deskPage.screenshot({ path: path.join(mediaDir, "web-desktop-gallery.png") });
    await deskCtx.close();
  } finally {
    await browser.close();
  }
})();
EOF

WEB_URL="$WEB_URL" MEDIA_DIR="$MEDIA_DIR" \
    NODE_PATH="$REPO_ROOT/tests/visual/node_modules" \
    node "$TMP_ROOT/capture_web.cjs"

echo "==> Recording Web Companion demo..."
MOLDURA_MEDIA_DIR="$MEDIA_DIR" "$SCRIPT_DIR/record-web-demo.sh"

echo "==> Captured README media:"
ls -lh "$MEDIA_DIR"
