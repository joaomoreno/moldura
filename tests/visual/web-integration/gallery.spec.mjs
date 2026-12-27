import { expect, test } from "@playwright/test";
import { setupMockApi } from "./helpers.mjs";

const INITIAL_PHOTOS = [
  {
    id: "111111111111",
    taken_at: "2025-01-01T10:00:00Z",
    width: 1920,
    height: 1080,
    url: "/photos/111111111111",
    thumb_url: "/thumbs/111111111111",
  },
  {
    id: "222222222222",
    taken_at: "2025-01-02T10:00:00Z",
    width: 1200,
    height: 1600,
    url: "/photos/222222222222",
    thumb_url: "/thumbs/222222222222",
  },
  {
    id: "333333333333",
    taken_at: "2025-01-03T10:00:00Z",
    width: 800,
    height: 600,
    url: "/photos/333333333333",
    thumb_url: "/thumbs/333333333333",
  },
];

test("gallery sort order, lightbox navigation, keyboard shortcuts, and single delete", async ({
  page,
}) => {
  const deletedIds = [];
  const mock = await setupMockApi(page, {
    photos: [...INITIAL_PHOTOS],
    onPhotoItem: async (route, state) => {
      if (route.request().method() === "DELETE") {
        const id = route.request().url().split("/").pop();
        deletedIds.push(id);
        state.photos = state.photos.filter((p) => p.id !== id);
        return route.fulfill({ status: 204 });
      }
      return route.fallback();
    },
  });

  await page.goto("/");
  const tiles = page.locator("#gallery-grid .photo-tile");
  await expect(tiles).toHaveCount(3);
  await expect(page.locator("#gallery-count")).toHaveText("(3)");

  // Default order is desc: newest (333...) first.
  await expect(tiles.first().locator("img")).toHaveAttribute("src", "/thumbs/333333333333");

  // Switch to asc: oldest (111...) first.
  await page.locator("#gallery-order").selectOption("asc");
  await expect(tiles.first().locator("img")).toHaveAttribute("src", "/thumbs/111111111111");

  // Open lightbox on first tile.
  await tiles.first().click();
  await expect(page.locator("#lightbox")).toBeVisible();
  await expect(page.locator("#lightbox-dims")).toHaveText("1920 × 1080");
  await expect(page.locator("#lightbox-prev")).toBeDisabled();
  await expect(page.locator("#lightbox-next")).toBeEnabled();

  // Navigate with ArrowRight and ArrowLeft.
  await page.keyboard.press("ArrowRight");
  await expect(page.locator("#lightbox-dims")).toHaveText("1200 × 1600");
  await page.keyboard.press("ArrowRight");
  await expect(page.locator("#lightbox-dims")).toHaveText("800 × 600");
  await expect(page.locator("#lightbox-next")).toBeDisabled();

  await page.keyboard.press("ArrowLeft");
  await expect(page.locator("#lightbox-dims")).toHaveText("1200 × 1600");

  // Delete confirmation cancel, then confirm.
  await page.locator("#lightbox-delete-btn").click();
  await expect(page.locator("#lightbox-delete-confirm")).toBeVisible();
  await page.locator("#lightbox-delete-no").click();
  await expect(page.locator("#lightbox-delete-confirm")).toBeHidden();

  await page.locator("#lightbox-delete-btn").click();
  await page.locator("#lightbox-delete-yes").click();
  await expect(page.locator("#lightbox")).toBeHidden();
  await expect(tiles).toHaveCount(2);
  await expect(page.locator("#toast")).toHaveText("Photo deleted");
  expect(deletedIds).toEqual(["222222222222"]);

  // Open lightbox and close via Escape.
  await tiles.first().click();
  await expect(page.locator("#lightbox")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#lightbox")).toBeHidden();

  const { pageErrors, cspViolations } = await mock.assertClean();
  expect(pageErrors).toEqual([]);
  expect(cspViolations).toEqual([]);
});

test("gallery multi-select and batch delete", async ({ page }) => {
  const deletedIds = [];
  await setupMockApi(page, {
    photos: [...INITIAL_PHOTOS],
    onPhotoItem: async (route, state) => {
      if (route.request().method() === "DELETE") {
        const id = route.request().url().split("/").pop();
        deletedIds.push(id);
        state.photos = state.photos.filter((p) => p.id !== id);
        return route.fulfill({ status: 204 });
      }
      return route.fallback();
    },
  });

  await page.goto("/");
  const tiles = page.locator("#gallery-grid .photo-tile");
  await expect(tiles).toHaveCount(3);

  await page.locator("#gallery-select-btn").click();
  await expect(page.locator("#gallery-batch-bar")).toBeVisible();
  await expect(page.locator("#gallery-selected-count")).toHaveText("0 selected");
  await expect(page.locator("#gallery-delete-selected-btn")).toBeDisabled();

  // Select all, then toggle off via Select all again.
  await page.locator("#gallery-select-all-btn").click();
  await expect(page.locator("#gallery-selected-count")).toHaveText("3 selected");
  await page.locator("#gallery-select-all-btn").click();
  await expect(page.locator("#gallery-selected-count")).toHaveText("0 selected");

  // Cancel select mode and re-enter to select 2 items.
  await page.locator("#gallery-cancel-select-btn").click();
  await expect(page.locator("#gallery-batch-bar")).toBeHidden();
  await page.locator("#gallery-select-btn").click();

  await tiles.nth(0).click();
  await tiles.nth(2).click();
  await expect(tiles.nth(0)).toHaveClass(/is-selected/);
  await expect(tiles.nth(2)).toHaveClass(/is-selected/);
  await expect(page.locator("#gallery-selected-count")).toHaveText("2 selected");

  await page.locator("#gallery-delete-selected-btn").click();
  await expect(page.locator("#gallery-batch-bar")).toBeHidden();
  await expect(tiles).toHaveCount(1);
  await expect(page.locator("#toast")).toHaveText("Deleted 2 photos");
  expect(deletedIds.sort()).toEqual(["111111111111", "333333333333"]);
});
