#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/home/dev/.cache/moldura-target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"

MEDIA_DIR="${MOLDURA_MEDIA_DIR:-$REPO_ROOT/docs/media}"
mkdir -p "$MEDIA_DIR"

OUT_MP4="$MEDIA_DIR/moldura-web-demo.mp4"
OUT_GIF="$MEDIA_DIR/moldura-web-demo.gif"

TMP_ROOT="$(mktemp -d)"
DATA_DIR="$TMP_ROOT/data"
RUN_DIR="$TMP_ROOT/run"
STOCK_DIR="$TMP_ROOT/stock"
VIDEO_DIR="$TMP_ROOT/video"
mkdir -p "$DATA_DIR" "$RUN_DIR" "$STOCK_DIR" "$VIDEO_DIR"

WEB_PID=""

cleanup() {
    set +e
    if [ -n "$WEB_PID" ] && kill -0 "$WEB_PID" 2>/dev/null; then
        kill "$WEB_PID" 2>/dev/null || true
        wait "$WEB_PID" 2>/dev/null || true
    fi
    rm -rf "$TMP_ROOT"
}
trap cleanup EXIT INT TERM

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

echo "==> Building release moldura-web binary..."
(cd "$REPO_ROOT" && cargo build --release --bin moldura-web)
WEB_BIN="$CARGO_TARGET_DIR/release/moldura-web"

echo "==> Fetching 5 scenic stock photographs (with synthetic fallback if offline)..."
fetch_stock() {
    local url="$1"
    local out="$2"
    local fallback_filter="$3"
    local mtime="$4"
    if ! curl -fsSL --max-time 15 "$url" -o "$out" 2>/dev/null; then
        ffmpeg -y -v error -f lavfi -i "$fallback_filter" -frames:v 1 "$out"
    fi
    touch -d "$mtime" "$out"
}

fetch_stock "https://picsum.photos/id/10/1600/1067.jpg" "$STOCK_DIR/alpine-lake.jpg" "testsrc=size=1200x800:rate=1" "2025-06-01T10:00:00Z"
fetch_stock "https://picsum.photos/id/15/1600/1067.jpg" "$STOCK_DIR/forest-waterfall.jpg" "mandelbrot=size=1200x800:rate=1" "2025-06-01T11:00:00Z"
fetch_stock "https://picsum.photos/id/29/1600/1067.jpg" "$STOCK_DIR/mountain-peaks.jpg" "smptebars=size=1200x800:rate=1" "2025-06-01T12:00:00Z"
fetch_stock "https://picsum.photos/id/42/1067/1600.jpg" "$STOCK_DIR/cafe-portrait.jpg" "testsrc2=size=800x1200:rate=1" "2025-06-01T13:00:00Z"
fetch_stock "https://picsum.photos/id/28/1600/1067.jpg" "$STOCK_DIR/woodland-stream.jpg" "rgbtestsrc=size=1200x800:rate=1" "2025-06-01T14:00:00Z"

printf 'ok\n' > "$RUN_DIR/data-status"
touch "$RUN_DIR/time-synced"
printf '{"width":800,"height":480,"rotation_deg":0}\n' > "$RUN_DIR/display.json"
printf '{"state":"connected","interface":"eth0","ip":"192.168.1.42","hostname":"moldura"}\n' > "$RUN_DIR/network.json"

WEB_PORT="${MOLDURA_WEB_DEMO_PORT:-18085}"
WEB_URL="http://127.0.0.1:${WEB_PORT}"

echo "==> Starting moldura-web on $WEB_URL..."
MOLDURA_DATA_DIR="$DATA_DIR" \
MOLDURA_RUN_DIR="$RUN_DIR" \
MOLDURA_HTTP_PORT="$WEB_PORT" \
MOLDURA_DISABLE_MDNS=1 \
    "$WEB_BIN" >"$TMP_ROOT/web.log" 2>&1 &
WEB_PID="$!"
wait_for_http "$WEB_URL/api/status"

echo "==> Recording Web UI demo via Playwright..."
cat > "$TMP_ROOT/record_web_demo.cjs" <<'EOF'
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

(async () => {
  const webUrl = process.env.WEB_URL;
  const stockDir = process.env.STOCK_DIR;
  const videoDir = process.env.VIDEO_DIR;

  const files = [
    "alpine-lake.jpg",
    "forest-waterfall.jpg",
    "mountain-peaks.jpg",
    "cafe-portrait.jpg",
    "woodland-stream.jpg",
  ].map((f) => path.join(stockDir, f));

  const browser = await chromium.launch();
  const context = await browser.newContext({
    viewport: { width: 960, height: 680 },
    recordVideo: { dir: videoDir, size: { width: 960, height: 680 } },
  });
  const page = await context.newPage();

  // CSP-safe CSSOM-only cursor + click ripple overlay.
  await page.addInitScript(() => {
    window.addEventListener("DOMContentLoaded", () => {
      const dot = document.createElement("div");
      dot.style.position = "fixed";
      dot.style.width = "18px";
      dot.style.height = "18px";
      dot.style.borderRadius = "999px";
      dot.style.background = "rgba(37, 99, 235, 0.85)";
      dot.style.border = "2px solid #ffffff";
      dot.style.boxShadow = "0 2px 6px rgba(0,0,0,0.35)";
      dot.style.pointerEvents = "none";
      dot.style.zIndex = "99999";
      dot.style.transform = "translate(-50%, -50%)";
      dot.style.transition = "left 0.08s linear, top 0.08s linear";
      dot.style.left = "-40px";
      dot.style.top = "-40px";
      document.body.appendChild(dot);

      document.addEventListener("mousemove", (e) => {
        dot.style.left = `${e.clientX}px`;
        dot.style.top = `${e.clientY}px`;
      });

      document.addEventListener("mousedown", (e) => {
        const ripple = document.createElement("div");
        ripple.style.position = "fixed";
        ripple.style.left = `${e.clientX}px`;
        ripple.style.top = `${e.clientY}px`;
        ripple.style.width = "18px";
        ripple.style.height = "18px";
        ripple.style.borderRadius = "999px";
        ripple.style.border = "2px solid rgba(37, 99, 235, 0.9)";
        ripple.style.pointerEvents = "none";
        ripple.style.zIndex = "99998";
        ripple.style.transform = "translate(-50%, -50%) scale(1)";
        ripple.style.opacity = "1";
        ripple.style.transition = "transform 0.35s ease-out, opacity 0.35s ease-out";
        document.body.appendChild(ripple);
        requestAnimationFrame(() => {
          ripple.style.transform = "translate(-50%, -50%) scale(2.4)";
          ripple.style.opacity = "0";
        });
        setTimeout(() => ripple.remove(), 380);
      });
    });
  });

  async function moveAndClick(locator) {
    const box = await locator.boundingBox();
    if (box) {
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 14 });
      await page.waitForTimeout(160);
    }
    await locator.click();
  }

  try {
    // 1. Empty state
    await page.goto(webUrl, { waitUntil: "networkidle" });
    await page.waitForSelector("#gallery-empty");
    await page.waitForTimeout(1100);

    // 2. Batch upload 5 scenic photos
    const picker = page.locator(".file-picker-btn");
    const box = await picker.boundingBox();
    if (box) {
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 16 });
      await page.waitForTimeout(250);
    }
    await page.locator("#file-input").setInputFiles(files);
    await page.locator("#gallery-grid .photo-tile").nth(4).waitFor({ timeout: 15000 });
    await page.waitForTimeout(1200);

    // 3. Clear queue & view gallery
    await moveAndClick(page.locator("#upload-clear-btn"));
    await page.waitForTimeout(1000);

    // 4. Toggle sort order: Newest first -> Oldest first
    await moveAndClick(page.locator("#gallery-order"));
    await page.locator("#gallery-order").selectOption("asc");
    await page.waitForTimeout(1200);

    // 5. Open lightbox, navigate, and delete one photo
    await moveAndClick(page.locator("#gallery-grid .photo-tile").first());
    await page.waitForSelector("#lightbox:not(.hidden)");
    for (let i = 0; i < 40; i++) {
      const ok = await page.locator("#lightbox-img").evaluate((img) => img.complete && img.naturalWidth > 0);
      if (ok) break;
      await page.waitForTimeout(100);
    }
    await page.waitForTimeout(800);

    await moveAndClick(page.locator("#lightbox-next"));
    await page.waitForTimeout(700);
    await moveAndClick(page.locator("#lightbox-next"));
    await page.waitForTimeout(700);

    await moveAndClick(page.locator("#lightbox-delete-btn"));
    await page.waitForTimeout(500);
    await moveAndClick(page.locator("#lightbox-delete-yes"));
    await page.locator("#lightbox").waitFor({ state: "hidden" });
    await page.waitForTimeout(900);

    // 6. Multi-select & batch delete 2 photos
    await moveAndClick(page.locator("#gallery-select-btn"));
    await page.waitForTimeout(500);
    await moveAndClick(page.locator("#gallery-grid .photo-tile").nth(0));
    await page.waitForTimeout(450);
    await moveAndClick(page.locator("#gallery-grid .photo-tile").nth(1));
    await page.waitForTimeout(600);
    await moveAndClick(page.locator("#gallery-delete-selected-btn"));
    for (let i = 0; i < 50; i++) {
      if ((await page.locator("#gallery-grid .photo-tile").count()) === 2) break;
      await page.waitForTimeout(100);
    }
    await page.waitForTimeout(1000);

    // 7. Settings tab
    await moveAndClick(page.locator('.tab[data-tab="settings"]'));
    await page.waitForSelector("#tab-settings:not(.hidden)");
    await page.waitForTimeout(600);

    await moveAndClick(page.locator("#cfg-interval"));
    await page.locator("#cfg-interval").fill("15");
    await moveAndClick(page.locator("#cfg-sort"));
    await page.locator("#cfg-sort").selectOption("shuffle");
    await page.locator("#cfg-brightness").fill("80");
    await page.locator("#cfg-brightness").dispatchEvent("input");
    await page.waitForTimeout(450);
    await moveAndClick(page.locator("#cfg-night-enabled"));
    await page.waitForTimeout(1100);

    // 8. System tab
    await moveAndClick(page.locator('.tab[data-tab="system"]'));
    await page.waitForSelector("#tab-system:not(.hidden)");
    await page.waitForTimeout(1800);
  } finally {
    const video = page.video();
    await page.close();
    await context.close();
    await browser.close();
    if (video) {
      const p = await video.path();
      fs.writeFileSync(path.join(videoDir, "recorded_path.txt"), p);
    }
  }
})();
EOF

WEB_URL="$WEB_URL" STOCK_DIR="$STOCK_DIR" VIDEO_DIR="$VIDEO_DIR" \
    NODE_PATH="$REPO_ROOT/tests/visual/node_modules" \
    node "$TMP_ROOT/record_web_demo.cjs"

RECORDED_WEBM="$(cat "$VIDEO_DIR/recorded_path.txt")"
test -s "$RECORDED_WEBM"

echo "==> Encoding MP4 ($OUT_MP4)..."
ffmpeg -y -v error -i "$RECORDED_WEBM" \
    -c:v libx264 -crf 22 -pix_fmt yuv420p -movflags +faststart "$OUT_MP4"

echo "==> Generating inline animated GIF ($OUT_GIF)..."
PALETTE="$TMP_ROOT/palette.png"
ffmpeg -y -v error -i "$OUT_MP4" \
    -vf "fps=12,scale=720:-1:flags=lanczos,palettegen=stats_mode=diff" \
    "$PALETTE"
ffmpeg -y -v error -i "$OUT_MP4" -i "$PALETTE" \
    -lavfi "fps=12,scale=720:-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=3" \
    "$OUT_GIF"

gif_bytes="$(wc -c < "$OUT_GIF")"
if [ "$gif_bytes" -gt 5242880 ]; then
    echo "==> GIF is ${gif_bytes} bytes (> 5 MB); re-encoding at 10 fps / 640px..."
    ffmpeg -y -v error -i "$OUT_MP4" \
        -vf "fps=10,scale=640:-1:flags=lanczos,palettegen=stats_mode=diff" \
        "$PALETTE"
    ffmpeg -y -v error -i "$OUT_MP4" -i "$PALETTE" \
        -lavfi "fps=10,scale=640:-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=bayer:bayer_scale=3" \
        "$OUT_GIF"
fi

echo "==> Recorded Web UI demo:"
ls -lh "$OUT_MP4" "$OUT_GIF"
