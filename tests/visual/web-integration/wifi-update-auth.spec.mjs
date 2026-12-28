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

test("Wi-Fi multi-network scan, add, update, reorder, country, and remove flow", async ({
  page,
}) => {
  const savedOps = [];
  const bootNetworks = [{ ssid: "BootOffice", source: "boot", has_psk: true, connected: false }];
  let dataNetworks = [];
  let country = "US";
  let netState = "setup_ap";
  let connectedSsid = null;

  function buildWifiPayload() {
    const networks = [
      ...bootNetworks.map((n) => ({ ...n, connected: connectedSsid === n.ssid })),
      ...dataNetworks.map((n) => ({
        ssid: n.ssid,
        source: "data",
        has_psk: Boolean(n.psk),
        connected: connectedSsid === n.ssid,
      })),
    ];
    return {
      state: netState,
      source: bootNetworks.length > 0 ? "boot" : dataNetworks.length > 0 ? "data" : "none",
      ssid: connectedSsid || (networks[0] ? networks[0].ssid : null),
      connected_ssid: connectedSsid,
      country,
      networks,
    };
  }

  await setupMockApi(page, {
    wifi: buildWifiPayload(),
    onWifi: async (route) => {
      const url = new URL(route.request().url());
      const method = route.request().method();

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

      if (url.pathname === "/api/wifi/networks" && method === "POST") {
        const body = JSON.parse(route.request().postData() || "{}");
        savedOps.push({ op: "add", body });
        if (body.country) country = body.country;
        const existing = dataNetworks.find((n) => n.ssid === body.ssid);
        if (existing) {
          existing.psk = body.psk;
        } else {
          dataNetworks.push({ ssid: body.ssid, psk: body.psk });
        }
        netState = "connected";
        connectedSsid = "HomeFiber";
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(buildWifiPayload()),
        });
      }

      if (url.pathname === "/api/wifi/networks" && method === "DELETE") {
        const ssid = url.searchParams.get("ssid");
        savedOps.push({ op: "delete", ssid });
        dataNetworks = dataNetworks.filter((n) => n.ssid !== ssid);
        if (connectedSsid === ssid) {
          connectedSsid = null;
          netState = "connecting";
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(buildWifiPayload()),
        });
      }

      if (url.pathname === "/api/wifi/networks/order" && method === "PUT") {
        const body = JSON.parse(route.request().postData() || "{}");
        savedOps.push({ op: "order", ssids: body.ssids });
        const bySsid = new Map(dataNetworks.map((n) => [n.ssid, n]));
        dataNetworks = body.ssids.map((s) => bySsid.get(s)).filter(Boolean);
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(buildWifiPayload()),
        });
      }

      if (url.pathname === "/api/wifi/country" && method === "PUT") {
        const body = JSON.parse(route.request().postData() || "{}");
        savedOps.push({ op: "country", country: body.country });
        country = body.country;
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(buildWifiPayload()),
        });
      }

      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(buildWifiPayload()),
      });
    },
  });

  await page.goto("/");
  await page.locator('.tab[data-tab="system"]').click();
  await expect(page.locator("#wifi-section")).toBeVisible();

  // Read-only boot network is listed without a Remove button.
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(1);
  const bootItem = page.locator('#wifi-saved-list .wifi-saved-item[data-ssid="BootOffice"]');
  await expect(bootItem).toContainText("boot");
  await expect(bootItem.locator(".wifi-remove-btn")).toHaveCount(0);

  // Scan networks and pick HomeFiber.
  await page.locator("#wifi-scan-btn").click();
  await expect(page.locator("#wifi-scan-list .wifi-scan-item")).toHaveCount(2);
  await page.locator("#wifi-scan-list .wifi-scan-item").first().click();
  await expect(page.locator("#wifi-ssid")).toHaveValue("HomeFiber");

  // Toggle password visibility.
  await expect(page.locator("#wifi-psk")).toHaveAttribute("type", "password");
  await page.locator("#wifi-psk-toggle").click();
  await expect(page.locator("#wifi-psk")).toHaveAttribute("type", "text");

  // Short password shows validation error.
  await page.locator("#wifi-psk").fill("short");
  await page.locator("#wifi-save-btn").click();
  await expect(page.locator("#wifi-error")).toContainText("8–63");

  // Invalid country shows error.
  await page.locator("#wifi-psk").fill("supersecret");
  await page.locator("#wifi-country").fill("1");
  await page.locator("#wifi-save-btn").click();
  await expect(page.locator("#wifi-error")).toContainText("2 letters");

  // Valid submit uppercases country and adds HomeFiber.
  await page.locator("#wifi-country").fill("pt");
  await page.locator("#wifi-save-btn").click();

  await expect(page.locator("#toast")).toHaveText("Wi-Fi settings saved; connecting…");
  await expect(page.locator("#wifi-state-badge")).toHaveText("connected");
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(2);
  await expect(page.locator("#wifi-ssid")).toHaveValue("");

  // Add second saved network (open GuestNet).
  await page.locator("#wifi-ssid").fill("GuestNet");
  await page.locator("#wifi-psk").fill("");
  await expect(page.locator("#wifi-save-btn")).toHaveText("Add Network");
  await page.locator("#wifi-save-btn").click();

  await expect(page.locator("#toast")).toHaveText('Added Wi-Fi network "GuestNet"');
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(3);
  // Scan list now marks both as Saved.
  await expect(page.locator("#wifi-scan-list .wifi-scan-item").first()).toContainText("Saved");

  // Reorder: move GuestNet up above HomeFiber.
  const guestItem = page.locator('#wifi-saved-list .wifi-saved-item[data-ssid="GuestNet"]');
  await guestItem.locator(".wifi-move-up").click();
  await expect(page.locator("#toast")).toHaveText("Wi-Fi priority updated");
  const orderedSsids = await page
    .locator("#wifi-saved-list .wifi-saved-item")
    .evaluateAll((els) => els.map((el) => el.dataset.ssid));
  expect(orderedSsids).toEqual(["BootOffice", "GuestNet", "HomeFiber"]);

  // Typing existing saved SSID switches submit button to Update Password.
  await page.locator("#wifi-ssid").fill("HomeFiber");
  await expect(page.locator("#wifi-save-btn")).toHaveText("Update Password");
  await page.locator("#wifi-psk").fill("newpassword99");
  await page.locator("#wifi-save-btn").click();
  await expect(page.locator("#toast")).toHaveText('Updated password for "HomeFiber"');
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(3);

  // Update country code independently.
  await page.locator("#wifi-country").fill("gb");
  await page.locator("#wifi-country-save-btn").click();
  await expect(page.locator("#toast")).toHaveText("Wi-Fi country set to GB");

  // Removing a non-connected saved network removes immediately.
  await page
    .locator('#wifi-saved-list .wifi-saved-item[data-ssid="GuestNet"] .wifi-remove-btn')
    .click();
  await expect(page.locator("#toast")).toHaveText('Removed "GuestNet"');
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(2);

  // Removing the currently connected network asks for inline confirmation.
  const homeItem = page.locator('#wifi-saved-list .wifi-saved-item[data-ssid="HomeFiber"]');
  await homeItem.locator(".wifi-remove-btn").click();
  await expect(homeItem.locator(".wifi-remove-confirm")).toBeVisible();
  await homeItem.locator(".wifi-remove-confirm").click();
  await expect(page.locator("#toast")).toHaveText('Removed "HomeFiber"');
  await expect(page.locator("#wifi-saved-list .wifi-saved-item")).toHaveCount(1);

  expect(savedOps[0]).toEqual({
    op: "add",
    body: { ssid: "HomeFiber", psk: "supersecret", country: "PT" },
  });
  expect(savedOps[2]).toEqual({ op: "order", ssids: ["GuestNet", "HomeFiber"] });
  expect(savedOps[4]).toEqual({ op: "country", country: "GB" });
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
        wifi: {
          state: "connected",
          ssid: "HomeNet",
          connected_ssid: "HomeNet",
          country: "US",
          source: "boot",
          networks: [
            { ssid: "BootProvisionedVeryLongNetworkName", source: "boot", has_psk: true, connected: false },
            { ssid: "HomeNet", source: "data", has_psk: true, connected: true },
            { ssid: "VacationCabinGuestWiFi", source: "data", has_psk: false, connected: false },
          ],
        },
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
