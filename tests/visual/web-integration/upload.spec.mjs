import { expect, test } from "@playwright/test";
import { SAMPLE_PNG_BYTES, setupMockApi } from "./helpers.mjs";

test("upload queue sends last_modified and client_now, shows statuses, and clears", async ({ page }) => {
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
            width: 800,
            height: 600,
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
        if (uploadCalls === 2) {
          return route.fulfill({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify({
              uploaded: [
                {
                  id: "aabbccddeeff",
                  taken_at: "2025-02-01T12:00:00Z",
                  width: 800,
                  height: 600,
                  url: "/photos/aabbccddeeff",
                  thumb_url: "/thumbs/aabbccddeeff",
                  duplicate: true,
                },
              ],
              errors: [],
            }),
          });
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({
            uploaded: [],
            errors: [{ filename: "clip.mp4", reason: "unsupported format" }],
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

  for (const body of capturedBodies) {
    expect(body).toContain('name="files[]"');
    expect(body).toContain('name="last_modified[]"');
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
  await expect(page.locator("#upload-queue")).toContainText("photo-100.png");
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

  const dataTransfer = await page.evaluateHandle(() => {
    const dt = new DataTransfer();
    dt.items.add(new File([new Uint8Array([137, 80, 78, 71])], "first.png", { type: "image/png" }));
    dt.items.add(new File([new Uint8Array([137, 80, 78, 71])], "second.png", { type: "image/png" }));
    return dt;
  });

  await page.locator("#drop-zone").dispatchEvent("dragover", { dataTransfer });
  await expect(page.locator("#drop-zone")).toHaveClass(/is-dragover/);
  await page.locator("#drop-zone").dispatchEvent("dragleave", { dataTransfer });
  await expect(page.locator("#drop-zone")).not.toHaveClass(/is-dragover/);

  await page.locator("#drop-zone").dispatchEvent("drop", { dataTransfer });
  await expect(page.locator("#upload-storage-banner")).toBeVisible();
  await expect(page.locator("#upload-queue")).toContainText("Skipped (storage full)");
  expect(postCount).toBe(1);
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
