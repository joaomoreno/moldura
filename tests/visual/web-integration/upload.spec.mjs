import { expect, test } from "@playwright/test";
import { SAMPLE_PNG_BYTES, setupMockApi } from "./helpers.mjs";

test("upload queue processes images in WASM workers, sends preprocessed payload, and clears", async ({ page }) => {
  const capturedBodies = [];
  let uploadCalls = 0;

  const mock = await setupMockApi(page, {
    onPhotos: async (route, state) => {
      const req = route.request();
      if (req.method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.photos),
        });
      }
      if (req.method() === "POST") {
        uploadCalls += 1;
        capturedBodies.push(req.postDataBuffer()?.toString("latin1") || "");
        if (uploadCalls === 1) {
          const entry = {
            id: "aabbccddeeff",
            taken_at: "2025-02-01T12:00:00Z",
            width: 64,
            height: 48,
            url: "/photos/aabbccddeeff",
            thumb_url: "/thumbs/aabbccddeeff",
            duplicate: false,
          };
          state.photos.push(entry);
          state.status.photo_count = state.photos.length;
          return route.fulfill({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify({ uploaded: [entry], errors: [] }),
          });
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            uploaded: [
              {
                id: "aabbccddeeff",
                taken_at: "2025-02-01T12:00:00Z",
                width: 64,
                height: 48,
                url: "/photos/aabbccddeeff",
                thumb_url: "/thumbs/aabbccddeeff",
                duplicate: true,
              },
            ],
            errors: [],
          }),
        });
      }
      return route.fallback();
    },
  });

  await page.goto("/");
  await expect(page.locator("#app-shell")).toBeVisible();

  await page.locator("#file-input").setInputFiles([
    { name: "one.png", mimeType: "image/png", buffer: SAMPLE_PNG_BYTES },
    { name: "dup.png", mimeType: "image/png", buffer: SAMPLE_PNG_BYTES },
    { name: "clip.mp4", mimeType: "video/mp4", buffer: Buffer.from("mp4") },
  ]);

  await expect(page.locator("#upload-progress-title")).toHaveText("Upload complete · 3 files");
  await expect(page.locator("#upload-summary-text")).toHaveText("1 uploaded · 1 duplicate · 1 failed");
  await expect(page.locator("#upload-queue .upload-item")).toHaveCount(1);
  await expect(page.locator("#upload-queue")).toContainText("clip.mp4");
  await expect(page.locator("#upload-queue")).toContainText("unsupported format");
  await expect(page.locator("#gallery-grid .photo-tile")).toHaveCount(1);

  // Only the 2 valid images hit /api/photos; clip.mp4 was rejected locally by WASM.
  expect(capturedBodies).toHaveLength(2);
  for (const body of capturedBodies) {
    expect(body).toContain('name="preprocessed"');
    expect(body).toContain('name="source_id"');
    expect(body).toContain('name="taken_at"');
    expect(body).toContain('name="photo"');
    expect(body).toContain('name="thumb"');
    expect(body).toContain('name="client_now"');
  }

  await page.locator("#upload-clear-btn").click();
  await expect(page.locator("#upload-panel")).toBeHidden();
  await expect(page.locator("#upload-queue")).toBeHidden();
  await expect(page.locator("#upload-summary")).toBeHidden();

  const { pageErrors, cspViolations } = await mock.assertClean();
  expect(pageErrors).toEqual([]);
  expect(cspViolations).toEqual([]);
});

test("upload falls back to raw files[] when WASM fails to load", async ({ page }) => {
  const capturedBodies = [];

  await page.route(/\/wasm\/moldura_wasm_bg\.wasm$/, (route) =>
    route.fulfill({ status: 404, body: "not found" })
  );

  const mock = await setupMockApi(page, {
    onPhotos: async (route, state) => {
      const req = route.request();
      if (req.method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.photos),
        });
      }
      capturedBodies.push(req.postDataBuffer()?.toString("latin1") || "");
      const entry = {
        id: "112233445566",
        taken_at: "2025-02-01T12:00:00Z",
        width: 64,
        height: 48,
        url: "/photos/112233445566",
        thumb_url: "/thumbs/112233445566",
        duplicate: false,
      };
      state.photos.push(entry);
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ uploaded: [entry], errors: [] }),
      });
    },
  });

  await page.goto("/");
  await expect(page.locator("#app-shell")).toBeVisible();

  await page.locator("#file-input").setInputFiles([
    { name: "fallback.png", mimeType: "image/png", buffer: SAMPLE_PNG_BYTES },
  ]);

  await expect(page.locator("#upload-progress-title")).toHaveText("Upload complete · 1 file");
  await expect(page.locator("#upload-summary-text")).toHaveText("1 uploaded");
  expect(capturedBodies).toHaveLength(1);
  expect(capturedBodies[0]).toContain('name="files[]"');
  expect(capturedBodies[0]).toContain('name="last_modified[]"');
  expect(capturedBodies[0]).toContain('name="client_now"');

  const { pageErrors, cspViolations } = await mock.assertClean();
  expect(pageErrors).toEqual([]);
  expect(cspViolations).toEqual([]);
});

test("large batch of 120 photos shows aggregate progress and only lists failures", async ({ page }) => {
  let uploadCalls = 0;

  const mock = await setupMockApi(page, {
    onPhotos: async (route, state) => {
      const req = route.request();
      if (req.method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.photos),
        });
      }
      if (req.method() === "POST") {
        uploadCalls += 1;
        if (uploadCalls === 50) {
          return route.fulfill({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify({
              uploaded: [{ id: "dup000000001", duplicate: true }],
              errors: [],
            }),
          });
        }
        if (uploadCalls === 100) {
          return route.fulfill({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify({
              uploaded: [],
              errors: [{ filename: "bad-100.mp4", reason: "unsupported format" }],
            }),
          });
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            uploaded: [{ id: `id${String(uploadCalls).padStart(10, "0")}`, duplicate: false }],
            errors: [],
          }),
        });
      }
      return route.fallback();
    },
  });

  await page.goto("/");
  await expect(page.locator("#app-shell")).toBeVisible();

  const files = Array.from({ length: 120 }, (_, i) => ({
    name: `photo-${String(i + 1).padStart(3, "0")}.png`,
    mimeType: "image/png",
    buffer: SAMPLE_PNG_BYTES,
  }));

  await page.locator("#file-input").setInputFiles(files);

  await expect(page.locator("#upload-progress-title")).toHaveText("Upload complete · 120 files", {
    timeout: 15000,
  });
  await expect(page.locator("#upload-summary-text")).toHaveText(
    "118 uploaded · 1 duplicate · 1 failed"
  );
  await expect(page.locator("#upload-queue .upload-item")).toHaveCount(1);
  await expect(page.locator("#upload-queue")).toContainText(/photo-\d{3}\.png/);
  await expect(page.locator("#upload-queue")).toContainText("unsupported format");

  const { pageErrors, cspViolations } = await mock.assertClean();
  expect(pageErrors).toEqual([]);
  expect(cspViolations).toEqual([]);
});

test("upload stops early on storage full and handles drag-and-drop", async ({ page }) => {
  let postCount = 0;

  await setupMockApi(page, {
    onPhotos: async (route, state) => {
      if (route.request().method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.photos),
        });
      }
      postCount += 1;
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          uploaded: [],
          errors: [{ filename: "first.png", reason: "storage full" }],
        }),
      });
    },
  });

  await page.goto("/");
  await expect(page.locator("#drop-zone")).toBeVisible();

  const pngArray = Array.from(SAMPLE_PNG_BYTES);
  const dataTransfer = await page.evaluateHandle((bytes) => {
    const dt = new DataTransfer();
    const u8 = new Uint8Array(bytes);
    for (let i = 1; i <= 6; i += 1) {
      dt.items.add(new File([u8], `photo-${i}.png`, { type: "image/png" }));
    }
    return dt;
  }, pngArray);

  await page.locator("#drop-zone").dispatchEvent("dragover", { dataTransfer });
  await expect(page.locator("#drop-zone")).toHaveClass(/is-dragover/);
  await page.locator("#drop-zone").dispatchEvent("dragleave", { dataTransfer });
  await expect(page.locator("#drop-zone")).not.toHaveClass(/is-dragover/);

  await page.locator("#drop-zone").dispatchEvent("drop", { dataTransfer });
  await expect(page.locator("#upload-storage-banner")).toBeVisible();
  await expect(page.locator("#upload-queue")).toContainText("Skipped (storage full)");
  expect(postCount).toBeLessThan(6);
});

test("upload triggers PIN screen when server responds 401 mid-upload", async ({ page }) => {
  await setupMockApi(page, {
    onPhotos: async (route, state) => {
      if (route.request().method() === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.photos),
        });
      }
      return route.fulfill({
        status: 401,
        contentType: "application/json",
        body: JSON.stringify({ error: "unauthorized" }),
      });
    },
  });

  await page.goto("/");
  await expect(page.locator("#app-shell")).toBeVisible();

  await page.locator("#file-input").setInputFiles([
    { name: "one.png", mimeType: "image/png", buffer: SAMPLE_PNG_BYTES },
    { name: "two.png", mimeType: "image/png", buffer: SAMPLE_PNG_BYTES },
  ]);

  await expect(page.locator("#pin-screen")).toBeVisible();
  await expect(page.locator("#pin-error")).toContainText("Session expired. Enter your PIN.");
});
