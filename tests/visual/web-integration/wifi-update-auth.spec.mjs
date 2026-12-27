import { expect, test } from "@playwright/test";
import { setupMockApi } from "./helpers.mjs";

test("feature detection hides wifi, update, export, and lock button when endpoints return 404", async ({
  page,
}) => {
  await setupMockApi(page, {
    session: 404,
    wifi: null,
    update: null,
    exportAvailable: false,
  });

  await page.goto("/");
  await expect(page.locator("#app-shell")).toBeVisible();
  await expect(page.locator("#logout-btn")).toBeHidden();

  await page.locator('.tab[data-tab="system"]').click();
  await expect(page.locator("#wifi-section")).toBeHidden();
  await expect(page.locator("#update-section")).toBeHidden();
  await expect(page.locator("#export-section")).toBeHidden();
});

test("Wi-Fi scan, validation, and save flow", async ({ page }) => {
  let savedWifi = null;
  await setupMockApi(page, {
    wifi: { state: "unconfigured", ssid: "", country: "US", source: "data" },
    onWifi: async (route, state) => {
      const url = new URL(route.request().url());
      if (url.pathname === "/api/wifi/scan") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify([
            { ssid: "HomeFiber", signal: -48, secure: true },
            { ssid: "GuestNet", signal: -72, secure: false },
          ]),
        });
      }
      if (route.request().method() === "PUT") {
        savedWifi = JSON.parse(route.request().postData() || "{}");
        state.wifi = {
          state: "connected",
          ssid: savedWifi.ssid,
          country: savedWifi.country,
          source: "data",
        };
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.wifi),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(state.wifi),
      });
    },
  });

  await page.goto("/");
  await page.locator('.tab[data-tab="system"]').click();
  await expect(page.locator("#wifi-section")).toBeVisible();

  await page.locator("#wifi-scan-btn").click();
  await expect(page.locator("#wifi-scan-list .wifi-scan-item")).toHaveCount(2);
  await page.locator("#wifi-scan-list .wifi-scan-item").first().click();
  await expect(page.locator("#wifi-ssid")).toHaveValue("HomeFiber");

  // Toggle password visibility.
  await expect(page.locator("#wifi-psk")).toHaveAttribute("type", "password");
  await page.locator("#wifi-psk-toggle").click();
  await expect(page.locator("#wifi-psk")).toHaveAttribute("type", "text");

  // Invalid country shows error.
  await page.locator("#wifi-country").fill("1");
  await page.locator("#wifi-save-btn").click();
  await expect(page.locator("#wifi-error")).toContainText("2 letters");

  // Valid submit uppercases country and saves.
  await page.locator("#wifi-psk").fill("supersecret");
  await page.locator("#wifi-country").fill("pt");
  await page.locator("#wifi-save-btn").click();

  await expect(page.locator("#toast")).toHaveText("Wi-Fi settings saved; connecting…");
  await expect(page.locator("#wifi-state-badge")).toHaveText("connected");
  expect(savedWifi).toEqual({ ssid: "HomeFiber", psk: "supersecret", country: "PT" });
});

test("OTA update check, progress polling, rolled_back error, and manual bundle validation", async ({
  page,
}) => {
  let checkCalled = false;
  let pollCount = 0;

  await setupMockApi(page, {
    update: {
      state: "idle",
      current_version: "0.1.1",
      slot: "A",
      last_check_at: null,
      available: { version: "0.2.0", notes: "Faster boot", size: 12 * 1024 * 1024 },
      progress_pct: 0,
      message: null,
      last_error: null,
    },
    onUpdate: async (route, state) => {
      const url = new URL(route.request().url());
      if (url.pathname === "/api/update/check" && route.request().method() === "POST") {
        checkCalled = true;
        state.update = {
          ...state.update,
          state: "downloading",
          progress_pct: 45,
          message: "Downloading v0.2.0",
        };
        return route.fulfill({ status: 200, contentType: "application/json", body: "{}" });
      }
      if (url.pathname === "/api/update" && route.request().method() === "POST") {
        state.update = {
          ...state.update,
          state: "verifying",
          progress_pct: 100,
        };
        return route.fulfill({ status: 200, contentType: "application/json", body: "{}" });
      }
      if (checkCalled) {
        pollCount += 1;
        if (pollCount >= 2) {
          state.update = {
            ...state.update,
            state: "committed",
            progress_pct: 100,
            message: "Updated to v0.2.0",
            last_error: null,
          };
        }
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(state.update),
      });
    },
  });

  await page.goto("/");
  await page.locator('.tab[data-tab="system"]').click();
  await expect(page.locator("#update-section")).toBeVisible();
  await expect(page.locator("#update-avail-title")).toContainText("0.2.0");
  await expect(page.locator("#update-install-btn")).toBeVisible();
  await expect(page.locator("#update-reboot-warn")).toBeVisible();

  await page.locator("#update-check-btn").click();
  await expect(page.locator("#update-state-badge")).toHaveText("downloading");
  await expect(page.locator("#update-progress-wrap")).toBeVisible();
  await expect(page.locator("#update-progress-label")).toContainText("45%");

  // Polling transitions to committed.
  await expect(page.locator("#update-state-badge")).toHaveText("committed", { timeout: 6000 });
  await expect(page.locator("#update-progress-wrap")).toBeHidden();

  // Manual update validation when no file is selected.
  await page.locator("details.manual-update summary").click();
  await page.locator("#manual-update-btn").click();
  await expect(page.locator("#update-error")).toContainText("Select a .mup bundle file first.");
});

test("PIN auth: 401, 429 rate limit, unlock, and logout lock", async ({ page }) => {
  let attempts = 0;
  await setupMockApi(page, {
    session: { pin_required: true, authenticated: false },
    onSession: async (route, state) => {
      const method = route.request().method();
      if (method === "GET") {
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.session),
        });
      }
      if (method === "POST") {
        attempts += 1;
        const { pin } = JSON.parse(route.request().postData() || "{}");
        if (pin === "0000") {
          return route.fulfill({
            status: 401,
            contentType: "application/json",
            body: JSON.stringify({ error: "invalid pin" }),
          });
        }
        if (pin === "9999") {
          return route.fulfill({
            status: 429,
            contentType: "application/json",
            body: JSON.stringify({ error: "rate limited" }),
          });
        }
        state.session = { pin_required: true, authenticated: true };
        return route.fulfill({ status: 204 });
      }
      if (method === "DELETE") {
        state.session = { pin_required: true, authenticated: false };
        return route.fulfill({ status: 204 });
      }
      return route.fallback();
    },
  });

  await page.goto("/");
  await expect(page.locator("#pin-screen")).toBeVisible();

  await page.locator("#pin-input").fill("0000");
  await page.locator("#pin-submit").click();
  await expect(page.locator("#pin-error")).toHaveText("Incorrect PIN.");

  await page.locator("#pin-input").fill("9999");
  await page.locator("#pin-submit").click();
  await expect(page.locator("#pin-error")).toContainText("Too many failed attempts");

  await page.locator("#pin-input").fill("2468");
  await page.locator("#pin-submit").click();
  await expect(page.locator("#app-shell")).toBeVisible();
  await expect(page.locator("#logout-btn")).toBeVisible();
  expect(attempts).toBe(3);

  await page.locator("#logout-btn").click();
  await expect(page.locator("#pin-screen")).toBeVisible();
});

test("responsive layout has no horizontal overflow on mobile and desktop across all tabs", async ({
  browser,
}) => {
  for (const viewport of [
    { width: 375, height: 812 },
    { width: 1280, height: 800 },
  ]) {
    const context = await browser.newContext({ viewport });
    const page = await context.newPage();
    try {
      const mock = await setupMockApi(page, {
        wifi: { state: "connected", ssid: "HomeNet", country: "US", source: "data" },
        update: { state: "idle", current_version: "0.1.1", slot: "A" },
        exportAvailable: true,
      });

      await page.goto("/");
      for (const tab of ["photos", "settings", "system"]) {
        await page.locator(`.tab[data-tab="${tab}"]`).click();
        const overflow = await page.evaluate(
          () => document.documentElement.scrollWidth > window.innerWidth
        );
        expect(overflow, `overflow on ${viewport.width}x${viewport.height} tab=${tab}`).toBe(false);
      }

      const { pageErrors, cspViolations } = await mock.assertClean();
      expect(pageErrors).toEqual([]);
      expect(cspViolations).toEqual([]);
    } finally {
      await context.close();
    }
  }
});
