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

  await expect(page.locator("#upload-queue .upload-item")).toHaveCount(3);
  await expect(page.locator("#upload-summary-text")).toHaveText("1 uploaded · 1 duplicate · 1 failed");
  await expect(page.locator("#upload-queue")).toContainText("Uploaded");
  await expect(page.locator("#upload-queue")).toContainText("Duplicate (already on frame)");
  await expect(page.locator("#upload-queue")).toContainText("unsupported format");
  await expect(page.locator("#gallery-grid .photo-tile")).toHaveCount(1);

  for (const body of capturedBodies) {
    expect(body).toContain('name="files[]"');
    expect(body).toContain('name="last_modified[]"');
    expect(body).toContain('name="client_now"');
  }

  await page.locator("#upload-clear-btn").click();
  await expect(page.locator("#upload-queue")).toBeHidden();
  await expect(page.locator("#upload-summary")).toBeHidden();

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
