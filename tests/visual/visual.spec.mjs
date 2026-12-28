import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";
import { expect, test } from "@playwright/test";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../..");
const ARTIFACTS_DIR = process.env.MOLDURA_ARTIFACTS_DIR
  ? path.resolve(process.env.MOLDURA_ARTIFACTS_DIR)
  : path.join(REPO_ROOT, "test-artifacts");
const WEB_SHOTS_DIR = path.join(ARTIFACTS_DIR, "screenshots", "web");
const RECORDINGS_DIR = path.join(ARTIFACTS_DIR, "recordings");

fs.mkdirSync(WEB_SHOTS_DIR, { recursive: true });
fs.mkdirSync(RECORDINGS_DIR, { recursive: true });

// Minimal pure-Node PNG encoder (RGB24) so fixtures require zero npm image deps.
function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c ^= buf[i];
    for (let k = 0; k < 8; k++) {
      c = (c >>> 1) ^ (c & 1 ? 0xedb88320 : 0);
    }
  }
  return (c ^ 0xffffffff) >>> 0;
}

function pngChunk(type, data) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(data.length, 0);
  const typeBuf = Buffer.from(type, "ascii");
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])), 0);
  return Buffer.concat([len, typeBuf, data, crcBuf]);
}

function makePng(width, height, rgbFn) {
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) {
    const rowStart = y * (width * 3 + 1);
    raw[rowStart] = 0; // filter type 0
    for (let x = 0; x < width; x++) {
      const [r, g, b] = rgbFn(x, y);
      const px = rowStart + 1 + x * 3;
      raw[px] = r;
      raw[px + 1] = g;
      raw[px + 2] = b;
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 2; // RGB
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", zlib.deflateSync(raw)),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

function createFixtures(dir) {
  const pngPath = path.join(dir, "landscape.png");
  fs.writeFileSync(
    pngPath,
    makePng(320, 200, (x, y) => [
      Math.round((x / 320) * 200 + 40),
      Math.round((y / 200) * 180 + 40),
      180,
    ])
  );

  // Generate a real JPEG via ffmpeg if available, otherwise fall back to a second distinct PNG.
  const jpgPath = path.join(dir, "portrait.jpg");
  try {
    execFileSync(
      "ffmpeg",
      [
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=160x240:rate=1",
        "-frames:v",
        "1",
        jpgPath,
      ],
      { stdio: "ignore" }
    );
  } catch {
    fs.writeFileSync(
      jpgPath.replace(/\.jpg$/, ".png"),
      makePng(160, 240, (x, y) => [220, Math.round((x / 160) * 200), Math.round((y / 240) * 200)])
    );
  }

  const actualJpg = fs.existsSync(jpgPath) ? jpgPath : jpgPath.replace(/\.jpg$/, ".png");

  const secondPngPath = path.join(dir, "square.png");
  fs.writeFileSync(
    secondPngPath,
    makePng(240, 240, (x, y) => [
      120,
      Math.round((x / 240) * 200 + 30),
      Math.round((y / 240) * 200 + 30),
    ])
  );
  const t1 = new Date("2025-01-01T10:00:00Z");
  const t2 = new Date("2025-01-02T10:00:00Z");
  const t3 = new Date("2025-01-03T10:00:00Z");
  fs.utimesSync(pngPath, t1, t1);
  fs.utimesSync(actualJpg, t2, t2);
  fs.utimesSync(secondPngPath, t3, t3);

  const mp4Path = path.join(dir, "clip.mp4");
  fs.writeFileSync(mp4Path, Buffer.from("\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isom", "latin1"));

  // Minimal valid 64x64 HEIC fixture (HEVC intra-coded solid blue-green tile, 384 bytes).
  const heicPath = path.join(dir, "iphone.heic");
  fs.writeFileSync(
    heicPath,
    Buffer.from(
      "AAAAGGZ0eXBoZWljAAAAAG1pZjFoZWljAAABRm1ldGEAAAAAAAAAIWhkbHIAAAAAAAAAAHBpY3QAAAAAAAAAAAAAAAAAAAAADnBpdG0AAAAAAAEAAAAeaWxvYwAAAABEAAABAAEAAAABAAABZgAAABoAAAAjaWluZgAAAAAAAQAAABVpbmZlAgAAAAABAABodmMxAAAAAMppcHJwAAAAq2lwY28AAABsaHZjQwEBQAAAAJAAAAAAAB7wAPz9+PgAAA8DoAABABdAAQwB//8BYAAAAwCQAAADAAADAB7wJKEAAQAfQgEBAWAAAAMAkAAAAwAAAwAeoCCBBZfuTCZuAhoMAaIAAQAIRAHBY02wQkAAAAAUaXNwZQAAAAAAAABAAAAAQAAAABBwaXhpAAAAAAMICAgAAAATY29scm5jbHgAAQANAAaAAAAAF2lwbWEAAAAAAAAAAQABBIECAwQAAAAibWRhdAAAABYmAa6JkN32/wz+R3p6/4pxf6Bmnf+A",
      "base64"
    )
  );
  const t4 = new Date("2025-01-04T10:00:00Z");
  fs.utimesSync(heicPath, t4, t4);

  return { pngPath, jpgPath: actualJpg, secondPngPath, mp4Path, heicPath };
}

async function attachErrorTracking(page) {
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err.message));
  await page.addInitScript(() => {
    window.__molduraCspViolations = [];
    document.addEventListener("securitypolicyviolation", (e) => {
      window.__molduraCspViolations.push(`${e.violatedDirective}:${e.blockedURI}`);
    });
  });
  return async () => {
    const cspViolations = await page.evaluate(() => window.__molduraCspViolations || []);
    expect(pageErrors).toEqual([]);
    expect(cspViolations).toEqual([]);
  };
}

async function saveNamedVideo(page, context, destName) {
  const video = page.video();
  await page.close();
  await context.close();
  if (!video) return;
  const srcPath = await video.path();
  if (srcPath && fs.existsSync(srcPath)) {
    const destPath = path.join(RECORDINGS_DIR, destName);
    fs.copyFileSync(srcPath, destPath);
    fs.unlinkSync(srcPath);
  }
}

let tmpDir;
let fixtures;

test.beforeAll(() => {
  tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "moldura-visual-fixtures-"));
  fixtures = createFixtures(tmpDir);
});

test.afterAll(() => {
  if (tmpDir && fs.existsSync(tmpDir)) {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("mobile (375x812): upload, rejections, duplicate, lightbox delete, settings & status", async ({
  browser,
}) => {
  const context = await browser.newContext({
    viewport: { width: 375, height: 812 },
    recordVideo: { dir: RECORDINGS_DIR, size: { width: 375, height: 812 } },
  });
  const page = await context.newPage();
  const assertNoErrors = await attachErrorTracking(page);

  try {
    await page.goto("/");
    await expect(page.locator("#app-shell")).toBeVisible();
    await expect(page.locator("#gallery-empty")).toBeVisible();
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
    ).toBe(true);
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "mobile-01-empty.png"), fullPage: true });

    // Batch upload: valid PNG, valid JPEG, second valid PNG, valid HEIC, invalid MP4.
    await page
      .locator("#file-input")
      .setInputFiles([
        fixtures.pngPath,
        fixtures.jpgPath,
        fixtures.secondPngPath,
        fixtures.mp4Path,
        fixtures.heicPath,
      ]);

    // Wait for all 5 uploads to finish (4 uploaded, 1 rejected MP4).
    await expect(page.locator("#upload-progress-title")).toHaveText("Upload complete · 5 files");
    await expect(page.locator("#upload-summary-text")).toHaveText("4 uploaded · 1 failed");
    await expect(page.locator("#upload-queue .upload-item")).toHaveCount(1);
    await expect(page.locator("#upload-queue")).toContainText("not supported");

    // 4 valid photos (including HEIC) should now be in the gallery grid.
    const tiles = page.locator("#gallery-grid .photo-tile");
    await expect(tiles).toHaveCount(4);
    await expect(page.locator("#gallery-count")).toHaveText("(4)");

    // Re-upload one valid file and verify duplicate detection.
    await page.locator("#file-input").setInputFiles([fixtures.jpgPath]);
    await expect(page.locator("#upload-progress-title")).toHaveText("Upload complete · 1 file");
    await expect(page.locator("#upload-summary-text")).toHaveText("1 duplicate");
    await expect(page.locator("#upload-queue")).toBeHidden();
    await expect(tiles).toHaveCount(4);

    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "mobile-02-upload-gallery.png"),
      fullPage: true,
    });

    // Clear upload panel.
    await page.locator("#upload-clear-btn").click();
    await expect(page.locator("#upload-panel")).toBeHidden();
    await expect(page.locator("#upload-queue")).toBeHidden();

    // Sort order toggle (desc -> asc) reverses tile order.
    const descSrcs = await tiles.locator("img").evaluateAll((imgs) => imgs.map((i) => i.getAttribute("src")));
    await page.locator("#gallery-order").selectOption("asc");
    await expect
      .poll(async () =>
        tiles.locator("img").evaluateAll((imgs) => imgs.map((i) => i.getAttribute("src")))
      )
      .toEqual([...descSrcs].reverse());

    // Open lightbox preview, test navigation (buttons + keyboard), then close with Escape.
    await tiles.first().click();
    await expect(page.locator("#lightbox")).toBeVisible();
    await expect
      .poll(async () =>
        page.locator("#lightbox-img").evaluate((img) => img.complete && img.naturalWidth > 0)
      )
      .toBe(true);
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "mobile-03-lightbox.png") });

    await page.locator("#lightbox-next").click();
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("ArrowRight");
    await expect(page.locator("#lightbox-next")).toBeDisabled();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("Escape");
    await expect(page.locator("#lightbox")).toBeHidden();

    // Multi-select & batch delete 3 photos, leaving 1 photo for desktop test.
    await page.locator("#gallery-select-btn").click();
    await expect(page.locator("#gallery-batch-bar")).toBeVisible();
    await tiles.nth(0).click();
    await tiles.nth(1).click();
    await tiles.nth(2).click();
    await expect(page.locator("#gallery-selected-count")).toHaveText("3 selected");
    await page.locator("#gallery-delete-selected-btn").click();
    await expect(tiles).toHaveCount(1);
    await expect(page.locator("#gallery-count")).toHaveText("(1)");

    // Reload and verify deletion persisted on the server.
    await page.reload();
    await expect(tiles).toHaveCount(1);
    await expect(page.locator("#gallery-count")).toHaveText("(1)");

    // Settings tab: update interval, brightness, night dim, and timezone, then reload & verify.
    await page.locator('.tab[data-tab="settings"]').click();
    await expect(page.locator("#tab-settings")).toBeVisible();

    await page.locator("#cfg-interval").fill("15");
    await page.locator("#cfg-brightness").fill("75");
    await page.locator("#cfg-brightness").dispatchEvent("change");
    if (!(await page.locator("#cfg-night-enabled").isChecked())) {
      await page.locator("#cfg-night-enabled").check();
    }
    await page.locator("#cfg-night-start").fill("21:30");
    await page.locator("#cfg-night-end").fill("06:30");
    await page.locator("#cfg-night-brightness").fill("20");
    await page.locator("#cfg-night-brightness").dispatchEvent("change");
    const savePromise = page.waitForResponse(
      (res) => res.url().includes("/api/config") && res.request().method() === "PUT"
    );
    await page.locator("#cfg-timezone").selectOption("America/New_York");

    const saveRes = await savePromise;
    expect(saveRes.status()).toBe(200);
    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "mobile-04-settings.png"),
      fullPage: true,
    });

    await page.reload();
    await page.locator('.tab[data-tab="settings"]').click();
    await expect(page.locator("#cfg-interval")).toHaveValue("15");
    await expect(page.locator("#cfg-brightness")).toHaveValue("75");
    await expect(page.locator("#cfg-night-enabled")).toBeChecked();
    await expect(page.locator("#cfg-night-start")).toHaveValue("21:30");
    await expect(page.locator("#cfg-night-end")).toHaveValue("06:30");
    await expect(page.locator("#cfg-night-brightness")).toHaveValue("20");
    await expect(page.locator("#cfg-timezone")).toHaveValue("America/New_York");

    // System tab: verify status list and multi-network Wi-Fi add/reorder/persistence.
    await page.locator('.tab[data-tab="system"]').click();
    await expect(page.locator("#tab-system")).toBeVisible();
    await expect(page.locator("#st-photos")).toHaveText("1");
    await expect(page.locator("#st-hostname")).not.toHaveText("-");

    await expect(page.locator("#wifi-section")).toBeVisible();
    await page.locator("#wifi-ssid").fill("HomeWiFi");
    await page.locator("#wifi-psk").fill("homepassword");
    await page.locator("#wifi-country").fill("US");
    await page.locator("#wifi-save-btn").click();
    await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(1);

    await page.locator("#wifi-ssid").fill("ParentsWiFi");
    await page.locator("#wifi-psk").fill("");
    await page.locator("#wifi-save-btn").click();
    await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(2);

    // Promote ParentsWiFi above HomeWiFi and verify persistence across reload.
    await page
      .locator('#wifi-saved-list .wifi-saved-item[data-ssid="ParentsWiFi"] .wifi-move-up')
      .click();
    await expect
      .poll(async () =>
        page
          .locator("#wifi-saved-list .wifi-saved-item")
          .evaluateAll((els) => els.map((el) => el.dataset.ssid))
      )
      .toEqual(["ParentsWiFi", "HomeWiFi"]);

    await page.reload();
    await page.locator('.tab[data-tab="system"]').click();
    await expect
      .poll(async () =>
        page
          .locator("#wifi-saved-list .wifi-saved-item")
          .evaluateAll((els) => els.map((el) => el.dataset.ssid))
      )
      .toEqual(["ParentsWiFi", "HomeWiFi"]);
    await expect(page.locator("#wifi-current-info")).toHaveText("2 networks configured (US).");
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
    ).toBe(true);
    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "mobile-05-system.png"),
      fullPage: true,
    });
    await assertNoErrors();
  } finally {
    await saveNamedVideo(page, context, "web-mobile.webm");
  }
});

test("desktop (1280x800): gallery, malformed HH:MM validation, and export.zip", async ({
  browser,
}) => {
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    recordVideo: { dir: RECORDINGS_DIR, size: { width: 1280, height: 800 } },
  });
  const page = await context.newPage();
  const assertNoErrors = await attachErrorTracking(page);

  try {
    await page.goto("/");
    await expect(page.locator("#app-shell")).toBeVisible();
    await expect(page.locator("#gallery-grid .photo-tile")).toHaveCount(1);
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)
    ).toBe(true);
    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "desktop-01-gallery.png"),
      fullPage: true,
    });

    // Settings: submit malformed HH:MM and verify field error is shown.
    await page.locator('.tab[data-tab="settings"]').click();
    const errPromise = page.waitForResponse(
      (res) => res.url().includes("/api/config") && res.request().method() === "PUT"
    );
    await page.locator("#cfg-night-start").fill("99:99");
    await page.locator("#cfg-night-start").dispatchEvent("change");
    const errRes = await errPromise;
    expect(errRes.status()).toBe(400);

    const nightStartErr = page.locator('[data-error-for="night_dim.start_hhmm"]');
    await expect(nightStartErr).toBeVisible();
    await expect(nightStartErr).not.toHaveText("");
    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "desktop-02-settings-error.png"),
      fullPage: true,
    });

    // Restore valid HH:MM.
    const fixPromise = page.waitForResponse(
      (res) => res.url().includes("/api/config") && res.request().method() === "PUT"
    );
    await page.locator("#cfg-night-start").fill("22:00");
    await page.locator("#cfg-night-start").dispatchEvent("change");
    expect((await fixPromise).status()).toBe(200);

    // System tab + multi-Wi-Fi display & removal + export.zip check.
    await page.locator('.tab[data-tab="system"]').click();
    await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(2);
    await expect(page.locator("#export-section")).toBeVisible();
    const exportRes = await page.request.get("/api/export.zip");
    expect(exportRes.status()).toBe(200);
    const zipBytes = await exportRes.body();
    expect(zipBytes.subarray(0, 2).toString("ascii")).toBe("PK");
    expect(zipBytes.toString("latin1")).toContain(".jpg");

    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "desktop-03-system.png"),
      fullPage: true,
    });

    await page
      .locator('#wifi-saved-list .wifi-saved-item[data-ssid="ParentsWiFi"] .wifi-remove-btn')
      .click();
    await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(1);
    await assertNoErrors();
  } finally {
    await saveNamedVideo(page, context, "web-desktop.webm");
  }
});

test("PIN auth flow (when MOLDURA_PIN_WEB_URL is configured)", async ({ browser }) => {
  const pinUrl = process.env.MOLDURA_PIN_WEB_URL;
  const adminPin = process.env.MOLDURA_ADMIN_PIN;
  test.skip(!pinUrl || !adminPin, "MOLDURA_PIN_WEB_URL and MOLDURA_ADMIN_PIN not set");

  const context = await browser.newContext({
    viewport: { width: 375, height: 812 },
  });
  const page = await context.newPage();
  try {
    await page.goto(pinUrl);
    await expect(page.locator("#pin-screen")).toBeVisible();
    await expect(page.locator("#app-shell")).toBeHidden();
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "pin-01-locked.png") });

    // Wrong PIN fails.
    await page.locator("#pin-input").fill("0000");
    await page.locator("#pin-submit").click();
    await expect(page.locator("#pin-error")).toBeVisible();
    await expect(page.locator("#pin-error")).toContainText("Incorrect PIN");

    // Right PIN unlocks.
    await page.locator("#pin-input").fill(adminPin);
    await page.locator("#pin-submit").click();
    await expect(page.locator("#app-shell")).toBeVisible();
    await expect(page.locator("#pin-screen")).toBeHidden();
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "pin-02-unlocked.png") });

    // Lock button revokes session cookie even across reload.
    await page.locator("#logout-btn").click();
    await expect(page.locator("#pin-screen")).toBeVisible();
    await page.reload();
    await expect(page.locator("#pin-screen")).toBeVisible();
  } finally {
    await context.close();
  }
});
