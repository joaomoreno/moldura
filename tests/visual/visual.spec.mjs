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

  const mp4Path = path.join(dir, "clip.mp4");
  fs.writeFileSync(mp4Path, Buffer.from("\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isom", "latin1"));

  const heicPath = path.join(dir, "iphone.heic");
  fs.writeFileSync(heicPath, Buffer.from("\x00\x00\x00\x18ftypheic\x00\x00\x00\x00heic", "latin1"));

  return { pngPath, jpgPath: actualJpg, mp4Path, heicPath };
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

  try {
    await page.goto("/");
    await expect(page.locator("#app-shell")).toBeVisible();
    await expect(page.locator("#gallery-empty")).toBeVisible();
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "mobile-01-empty.png"), fullPage: true });

    // Batch upload: valid PNG, valid JPEG, invalid MP4, fake HEIC.
    await page
      .locator("#file-input")
      .setInputFiles([fixtures.pngPath, fixtures.jpgPath, fixtures.mp4Path, fixtures.heicPath]);

    const queueItems = page.locator("#upload-queue .upload-item");
    await expect(queueItems).toHaveCount(4);

    // Wait for all 4 uploads to finish (no item still says "Queued" or "Uploading").
    await expect(page.locator("#upload-queue")).toContainText("Uploaded");
    await expect(page.locator("#upload-queue")).toContainText("HEIC/HEIF");
    await expect(page.locator("#upload-queue")).toContainText("not supported");

    // 2 valid photos should now be in the gallery grid.
    const tiles = page.locator("#gallery-grid .photo-tile");
    await expect(tiles).toHaveCount(2);
    await expect(page.locator("#gallery-count")).toHaveText("(2)");

    // Re-upload one valid file and verify duplicate detection.
    await page.locator("#file-input").setInputFiles([fixtures.jpgPath]);
    await expect(page.locator("#upload-queue")).toContainText("Duplicate (already on frame)");
    await expect(tiles).toHaveCount(2);

    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "mobile-02-upload-gallery.png"),
      fullPage: true,
    });

    // Open lightbox preview, verify image loaded, then delete one photo.
    await tiles.first().click();
    await expect(page.locator("#lightbox")).toBeVisible();
    await expect
      .poll(async () =>
        page.locator("#lightbox-img").evaluate((img) => img.complete && img.naturalWidth > 0)
      )
      .toBe(true);
    await page.screenshot({ path: path.join(WEB_SHOTS_DIR, "mobile-03-lightbox.png") });

    await page.locator("#lightbox-delete-btn").click();
    await page.locator("#lightbox-delete-yes").click();
    await expect(page.locator("#lightbox")).toBeHidden();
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

    // System tab: verify status list renders.
    await page.locator('.tab[data-tab="system"]').click();
    await expect(page.locator("#tab-system")).toBeVisible();
    await expect(page.locator("#st-photos")).toHaveText("1");
    await expect(page.locator("#st-hostname")).not.toHaveText("-");
    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "mobile-05-system.png"),
      fullPage: true,
    });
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

  try {
    await page.goto("/");
    await expect(page.locator("#app-shell")).toBeVisible();
    await expect(page.locator("#gallery-grid .photo-tile")).toHaveCount(1);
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

    // System tab + export.zip check.
    await page.locator('.tab[data-tab="system"]').click();
    await expect(page.locator("#export-section")).toBeVisible();
    const exportRes = await page.request.get("/api/export.zip");
    expect(exportRes.status()).toBe(200);
    const zipBytes = await exportRes.body();
    expect(zipBytes.subarray(0, 2).toString("ascii")).toBe("PK");

    await page.screenshot({
      path: path.join(WEB_SHOTS_DIR, "desktop-03-system.png"),
      fullPage: true,
    });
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
  } finally {
    await context.close();
  }
});
