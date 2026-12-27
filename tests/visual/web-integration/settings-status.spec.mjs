import { expect, test } from "@playwright/test";
import { defaultStatus, setupMockApi } from "./helpers.mjs";

test("settings timezone suggestion, debounced save, and 400 field error handling", async ({
  browser,
}) => {
  const context = await browser.newContext({
    viewport: { width: 375, height: 812 },
    timezoneId: "America/New_York",
  });
  const page = await context.newPage();

  try {
    let putPayloads = [];
    const mock = await setupMockApi(page, {
      onConfig: async (route, state) => {
        if (route.request().method() === "PUT") {
          const body = JSON.parse(route.request().postData() || "{}");
          putPayloads.push(body);
          if (body.night_dim?.start_hhmm === "99:99") {
            return route.fulfill({
              status: 400,
              contentType: "application/json",
              body: JSON.stringify({ error: "invalid start_hhmm" }),
            });
          }
          if (body.timezone === "Bad/Zone") {
            return route.fulfill({
              status: 400,
              contentType: "application/json",
              body: JSON.stringify({ error: "unknown timezone", field: "timezone" }),
            });
          }
          state.config = body;
          return route.fulfill({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify(state.config),
          });
        }
        return route.fulfill({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(state.config),
        });
      },
    });

    await page.goto("/");
    await page.locator('.tab[data-tab="settings"]').click();
    await expect(page.locator("#tab-settings")).toBeVisible();

    // Browser timezone differs from UTC -> suggestion banner visible.
    await expect(page.locator("#tz-suggestion")).toBeVisible();
    await expect(page.locator("#tz-suggestion-text")).toContainText("America/New_York");
    await page.locator("#tz-apply-btn").click();
    await expect(page.locator("#tz-suggestion")).toBeHidden();
    await expect(page.locator("#cfg-timezone")).toHaveValue("America/New_York");
    await expect(page.locator("#toast")).toHaveText("Settings saved");

    // Malformed start_hhmm triggers field-level 400 error & .is-invalid class.
    await page.locator("#cfg-night-start").fill("99:99");
    await page.locator("#cfg-night-start").dispatchEvent("change");
    const errEl = page.locator('[data-error-for="night_dim.start_hhmm"]');
    await expect(errEl).toBeVisible();
    await expect(errEl).toContainText("start_hhmm");
    await expect(page.locator("#cfg-night-start")).toHaveClass(/is-invalid/);

    // Fixing start_hhmm clears error and saves.
    await page.locator("#cfg-night-start").fill("22:30");
    await page.locator("#cfg-night-start").dispatchEvent("change");
    await expect(errEl).toBeHidden();
    await expect(page.locator("#cfg-night-start")).not.toHaveClass(/is-invalid/);
    expect(putPayloads.length).toBeGreaterThanOrEqual(3);

    const { pageErrors, cspViolations } = await mock.assertClean();
    expect(pageErrors).toEqual([]);
    expect(cspViolations).toEqual([]);
  } finally {
    await context.close();
  }
});

test("global banners for display_known=false, data_status=readonly/failed, setup_ap, and status refresh", async ({
  page,
}) => {
  let statusCall = 0;
  await setupMockApi(page, {
    status: defaultStatus({
      display_known: false,
      data_status: "readonly",
      undervoltage_detected: true,
      network: { state: "setup_ap", interface: "wlan0", ip: "192.168.4.1", hostname: "moldura" },
    }),
    onStatus: async (route, state) => {
      statusCall += 1;
      if (statusCall >= 2) {
        state.status = defaultStatus({
          display_known: true,
          photo_count: 7,
          data_status: "failed",
          network: { state: "connected", interface: "eth0", ip: "10.0.0.5", hostname: "moldura" },
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(state.status),
      });
    },
  });

  await page.goto("/");

  // setup_ap auto-switches to System tab and shows banner.
  await expect(page.locator("#tab-system")).toBeVisible();
  await expect(page.locator("#setup-ap-banner")).toBeVisible();
  await expect(page.locator("#display-unknown-banner")).toBeVisible();
  await expect(page.locator("#data-status-banner")).toContainText("read-only");
  await expect(page.locator("#undervoltage-banner")).toBeVisible();
  await expect(page.locator("#st-display")).toContainText("(default)");

  // Refresh status -> switches to data_status=failed and connected network.
  await page.locator("#status-refresh-btn").click();
  await expect(page.locator("#st-photos")).toHaveText("7");
  await expect(page.locator("#st-ip")).toHaveText("10.0.0.5");
  await expect(page.locator("#data-status-banner")).toContainText("failed to mount");
  await expect(page.locator("#display-unknown-banner")).toBeHidden();
  await expect(page.locator("#undervoltage-banner")).toBeHidden();
  await expect(page.locator("#setup-ap-banner")).toBeHidden();
});
