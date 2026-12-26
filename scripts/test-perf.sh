#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/dev/.cache/moldura-target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

PERF_DIR="${MOLDURA_ARTIFACTS_DIR:-$REPO_ROOT/test-artifacts}/perf"
FRAMES_OUT="$PERF_DIR/frames"
OUT_MP4="$PERF_DIR/slideshow-and-100-photo-scroll.mp4"
PERF_LOG="$PERF_DIR/frames.jsonl"
mkdir -p "$FRAMES_OUT"
rm -f "$PERF_LOG" "$OUT_MP4" "$FRAMES_OUT"/*.png

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
STOCK_DIR="$TMP_ROOT/stock"
PHOTOS_DIR="$TMP_ROOT/photos100"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$STOCK_DIR" "$PHOTOS_DIR"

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
    for d in 95 94 93 92 91; do
        if [ ! -e "/tmp/.X${d}-lock" ] && [ ! -e "/tmp/.X11-unix/X${d}" ]; then
            echo ":$d"
            return 0
        fi
    done
    echo ":95"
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

echo "==> Fetching 5 stock photographs (with synthetic fallback if offline)..."
fetch_stock() {
    local url="$1"
    local out="$2"
    local fallback_filter="$3"
    if ! curl -fsSL --max-time 15 "$url" -o "$out" 2>/dev/null; then
        ffmpeg -y -v error -f lavfi -i "$fallback_filter" -frames:v 1 "$out"
    fi
}

fetch_stock "https://picsum.photos/id/10/1600/1067.jpg" "$STOCK_DIR/0.jpg" "testsrc=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/15/1600/1067.jpg" "$STOCK_DIR/1.jpg" "mandelbrot=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/29/1600/1067.jpg" "$STOCK_DIR/2.jpg" "smptebars=size=1200x800:rate=1"
fetch_stock "https://picsum.photos/id/42/1067/1600.jpg" "$STOCK_DIR/3.jpg" "testsrc2=size=800x1200:rate=1"
fetch_stock "https://picsum.photos/id/28/1600/1067.jpg" "$STOCK_DIR/4.jpg" "rgbtestsrc=size=1200x800:rate=1"

echo "==> Generating 100 numbered (#001..#100) stock-derived photos..."
export STOCK_DIR PHOTOS_DIR
# shellcheck disable=SC2016
seq 0 99 | xargs -P 4 -I {} sh -c '
    idx="{}"
    num=$((idx + 1))
    label=$(printf "#%03d" "$num")
    base="$STOCK_DIR/$((idx % 5)).jpg"
    out=$(printf "%s/photo_%03d.jpg" "$PHOTOS_DIR" "$num")
    hue=$(( (idx * 17) % 360 ))
    ffmpeg -y -v error -i "$base" \
        -vf "hue=h=${hue},drawtext=text='\''${label}'\'':fontcolor=white:fontsize=140:box=1:boxcolor=black@0.72:boxborderw=18:x=(w-text_w)/2:y=(h-text_h)/2" \
        -q:v 4 "$out"
'

printf 'ok\n' > "$RUN_DIR/data-status"
printf '{"state":"connected","interface":"eth0","ip":"127.0.0.1","hostname":"moldura"}\n' > "$RUN_DIR/network.json"

WEB_PORT="${MOLDURA_PERF_PORT:-18083}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"

echo "==> Starting moldura-web on $WEB_URL..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

echo "==> Uploading 100 photos (#001..#100) with deterministic timestamps..."
base_ms=1704067200000
for batch_start in 1 11 21 31 41 51 61 71 81 91; do
    curl_args=(-sf -H "Host: localhost")
    for offset in 0 1 2 3 4 5 6 7 8 9; do
        num=$((batch_start + offset))
        p=$(printf "%s/photo_%03d.jpg" "$PHOTOS_DIR" "$num")
        ts_ms=$((base_ms + num * 1000))
        curl_args+=(-F "files[]=@${p}" -F "last_modified[]=${ts_ms}")
    done
    curl "${curl_args[@]}" "$WEB_URL/api/photos" >/dev/null
done

PHOTO_COUNT="$(curl -sf -H "Host: localhost" "$WEB_URL/api/photos" | jq 'length')"
echo "Uploaded photo count: $PHOTO_COUNT"
[ "$PHOTO_COUNT" -eq 100 ] || { echo "Expected 100 photos, got $PHOTO_COUNT" >&2; exit 1; }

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

echo "==> Starting moldura-display with MOLDURA_PERF_LOG=$PERF_LOG..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_PERF_LOG="$PERF_LOG" \
    "$DISPLAY_BIN" --desktop --size 800x480 \
    >"$TMP_ROOT/display.log" 2>&1 &
DISPLAY_PID="$!"
sleep 1.0

echo "==> Recording 30 FPS screen capture to $OUT_MP4..."
ffmpeg -y -v error -f x11grab -draw_mouse 0 -framerate 30 -video_size 800x480 -i "$DISP" \
    -c:v libx264 -pix_fmt yuv420p -preset ultrafast "$OUT_MP4" &
FFMPEG_PID="$!"

# 1. Slideshow crossfades: #001 -> #002 -> #003 (2+ full 3s cycles + 0.5s crossfades)
sleep 7.5

# 2. Open 100-photo gallery at #001..#006
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240
sleep 0.8

# 3. Slow 1:1 finger drag to demonstrate direct tracking
python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 400 380 400 120 35
sleep 0.7

# 4. Smooth inertial flings down to #100 (and bottom rubber-band check)
for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14; do
    python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 400 420 400 60 12
    sleep 0.55
done
sleep 0.5

# 5. Smooth inertial flings back up into middle of collection, then tap a tile
for _ in 1 2 3 4 5 6; do
    python3 "$REPO_ROOT/tests/visual/x11_helper.py" swipe 400 60 400 420 12
    sleep 0.55
done
sleep 0.4
python3 "$REPO_ROOT/tests/visual/x11_helper.py" tap 400 240
sleep 1.5

# Stop recording and flush perf log cleanly via SIGINT
kill -INT "$FFMPEG_PID" 2>/dev/null || true
wait "$FFMPEG_PID" 2>/dev/null || true
FFMPEG_PID=""

kill -INT "$DISPLAY_PID" 2>/dev/null || true
wait "$DISPLAY_PID" 2>/dev/null || true
DISPLAY_PID=""

echo "==> Extracting representative keyframes..."
ffmpeg -y -v error -ss 3.2 -i "$OUT_MP4" -frames:v 1 "$FRAMES_OUT/01-slideshow-crossfade.png"
ffmpeg -y -v error -ss 8.1 -i "$OUT_MP4" -frames:v 1 "$FRAMES_OUT/02-gallery-top.png"
ffmpeg -y -v error -ss 13.0 -i "$OUT_MP4" -frames:v 1 "$FRAMES_OUT/03-gallery-mid-scroll.png"
ffmpeg -y -v error -ss 18.8 -i "$OUT_MP4" -frames:v 1 "$FRAMES_OUT/04-gallery-bottom-100.png"
ffmpeg -y -v error -ss 25.0 -i "$OUT_MP4" -frames:v 1 "$FRAMES_OUT/05-slideshow-selected.png"

echo "==> Analyzing frame-time telemetry ($PERF_LOG)..."
python3 - "$PERF_LOG" <<'PY'
import json
import sys

path = sys.argv[1]
with open(path, "r", encoding="utf-8") as f:
    rows = [json.loads(line) for line in f if line.strip()]

if not rows:
    raise SystemExit("No perf samples recorded!")

def pct(vals, p):
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]

cf_bursts = []
cur = []
for r in rows:
    if r["mode"] == "slideshow" and 0.0 < r["crossfade_t"] < 1.0:
        cur.append(r)
    else:
        if cur:
            cf_bursts.append(cur)
            cur = []
if cur:
    cf_bursts.append(cur)

cf_all = [r for b in cf_bursts for r in b]
gallery_rows = [r for r in rows if r["mode"] == "gallery"]

print(f"Total recorded rendered frames: {len(rows)}")
print(f"Crossfade transitions captured: {len(cf_bursts)}")
if cf_bursts:
    per_burst = [len(b) for b in cf_bursts]
    dur_s = [(b[-1]["ts_ms"] - b[0]["ts_ms"]) / 1000.0 for b in cf_bursts]
    fps_list = [
        (len(b) / d if d > 0 else 0.0) for b, d in zip(cf_bursts, dur_s)
    ]
    print(f"  Frames per 0.5s crossfade: {per_burst}")
    print(f"  Achieved crossfade FPS:    {[round(x, 1) for x in fps_list]}")
    print(
        f"  Crossfade render_ms p50={pct([r['render_ms'] for r in cf_all], 50):.2f} "
        f"p95={pct([r['render_ms'] for r in cf_all], 95):.2f} "
        f"max={max(r['render_ms'] for r in cf_all):.2f}"
    )
    print(
        f"  Crossfade total_ms  p50={pct([r['total_ms'] for r in cf_all], 50):.2f} "
        f"p95={pct([r['total_ms'] for r in cf_all], 95):.2f} "
        f"max={max(r['total_ms'] for r in cf_all):.2f}"
    )

if gallery_rows:
    scroll_vals = [r["scroll_y"] for r in gallery_rows]
    vis_vals = [r["visible_tiles"] for r in gallery_rows]
    span_s = max(0.001, (gallery_rows[-1]["ts_ms"] - gallery_rows[0]["ts_ms"]) / 1000.0)
    print(f"Gallery frames: {len(gallery_rows)} over {span_s:.2f}s")
    print(f"  Scroll Y range: {min(scroll_vals):.1f} .. {max(scroll_vals):.1f} px")
    print(f"  Visible tiles per frame: min={min(vis_vals)} max={max(vis_vals)} (of 100 photos)")
    print(
        f"  Gallery render_ms   p50={pct([r['render_ms'] for r in gallery_rows], 50):.2f} "
        f"p95={pct([r['render_ms'] for r in gallery_rows], 95):.2f} "
        f"max={max(r['render_ms'] for r in gallery_rows):.2f}"
    )
    print(
        f"  Gallery total_ms    p50={pct([r['total_ms'] for r in gallery_rows], 50):.2f} "
        f"p95={pct([r['total_ms'] for r in gallery_rows], 95):.2f} "
        f"max={max(r['total_ms'] for r in gallery_rows):.2f}"
    )

# Frames in the middle of an active scroll/drag (consecutive frames with changing scroll_y)
active_scroll_dts = [
    gallery_rows[i]["dt_ms"]
    for i in range(2, len(gallery_rows))
    if abs(gallery_rows[i]["scroll_y"] - gallery_rows[i - 1]["scroll_y"]) > 0.1
    and abs(gallery_rows[i - 1]["scroll_y"] - gallery_rows[i - 2]["scroll_y"]) > 0.1
]
if active_scroll_dts:
    print(
        f"  Active scroll dt_ms p50={pct(active_scroll_dts, 50):.2f} "
        f"p95={pct(active_scroll_dts, 95):.2f} max={max(active_scroll_dts):.2f} "
        f"(n={len(active_scroll_dts)})"
    )

assert len(cf_bursts) >= 2, f"Expected >= 2 crossfades, got {len(cf_bursts)}"
min_cf_frames = min(len(b) for b in cf_bursts)
assert min_cf_frames >= 12, f"Sluggish crossfade: only {min_cf_frames} frames in a 0.5s transition"

assert gallery_rows, "No gallery frames recorded"
assert active_scroll_dts, "No active scroll frames recorded"
active_dt_p95 = pct(active_scroll_dts, 95)
assert active_dt_p95 < 25.0, f"Sluggish active scroll/drag frame delta: p95 dt_ms={active_dt_p95:.2f}"
min_y = min(r["scroll_y"] for r in gallery_rows)
max_y = max(r["scroll_y"] for r in gallery_rows)
assert min_y >= -140.0, f"Runaway upward overscroll: {min_y:.1f}"
assert max_y <= 8500.0, f"Runaway downward overscroll: {max_y:.1f}"
assert max_y - min_y >= 6000.0, f"Expected >= 6000 px gallery scroll, got {max_y - min_y:.1f}"
min_vis = min(r["visible_tiles"] for r in gallery_rows)
max_vis = max(r["visible_tiles"] for r in gallery_rows)
assert min_vis >= 6, f"Blank/empty gallery frame detected (min visible_tiles={min_vis})"
assert max_vis <= 18, f"Expected O(visible) <= 18 tiles, got {max_vis}"
gal_p95 = pct([r["render_ms"] for r in gallery_rows], 95)
assert gal_p95 < 16.0, f"Gallery p95 render_ms too high: {gal_p95:.2f}"
print("PASS: All crossfade and 100-photo gallery scroll performance assertions passed!")
PY
