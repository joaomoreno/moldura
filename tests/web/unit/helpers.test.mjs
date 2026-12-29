import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { formatTakenAt } from "../../../web/gallery.js";
import {
  getTimezonesList,
  inferErrorField,
  normalizeSortOrder,
} from "../../../web/settings.js";
import { getUpdateUiState } from "../../../web/update.js";
import {
  computeOverallPercent,
  defaultWorkerConcurrency,
  formatUploadSummary,
  isStorageFullReason,
} from "../../../web/upload.js";
import { normalizeWifiNetworks, reorderSsids, validateWifiInput } from "../../../web/wifi.js";

describe("upload helpers", () => {
  it("detects storage full errors case-insensitively", () => {
    assert.equal(isStorageFullReason("storage full"), true);
    assert.equal(isStorageFullReason("Storage Full: 12 MB left"), true);
    assert.equal(isStorageFullReason("unsupported format"), false);
    assert.equal(isStorageFullReason(null), false);
  });

  it("formats upload summary across counts", () => {
    assert.equal(formatUploadSummary(0, 0, 0), "Uploading…");
    assert.equal(formatUploadSummary(3, 0, 0), "3 uploaded");
    assert.equal(formatUploadSummary(1, 2, 1), "1 uploaded · 2 duplicate · 1 failed");
    assert.equal(formatUploadSummary(0, 1, 0), "1 duplicate");
  });

  it("computes clamped overall upload percentage across batches", () => {
    assert.equal(computeOverallPercent(0, 0, 50), 0);
    assert.equal(computeOverallPercent(0, 100, 50), 1);
    assert.equal(computeOverallPercent(25, 100, 0), 25);
    assert.equal(computeOverallPercent(99, 100, 50), 100);
    assert.equal(computeOverallPercent(100, 100, 100), 100);
  });

  it("bounds worker concurrency for desktop and mobile devices", () => {
    assert.equal(
      defaultWorkerConcurrency({ userAgent: "Mozilla/5.0 (Macintosh)", hardwareConcurrency: 12 }),
      4
    );
    assert.equal(
      defaultWorkerConcurrency({ userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)", hardwareConcurrency: 6 }),
      2
    );
    assert.equal(
      defaultWorkerConcurrency({ userAgent: "Mozilla/5.0 (Linux; Android 14)", hardwareConcurrency: 8 }),
      2
    );
    assert.equal(defaultWorkerConcurrency({ userAgent: "", hardwareConcurrency: 1 }), 1);
  });
});

describe("gallery helpers", () => {
  it("formats taken_at timestamps in requested timezone with fallbacks", () => {
    assert.equal(formatTakenAt(""), "");
    assert.equal(formatTakenAt("not-a-date"), "not-a-date");

    const utcStr = formatTakenAt("2025-01-15T18:30:00Z", "UTC");
    assert.ok(utcStr.includes("2025"));

    const nyStr = formatTakenAt("2025-01-15T18:30:00Z", "America/New_York");
    assert.ok(nyStr.includes("2025"));

    // Invalid timezone falls back to local string rather than throwing.
    const fallbackStr = formatTakenAt("2025-01-15T18:30:00Z", "Invalid/Zone");
    assert.ok(typeof fallbackStr === "string" && fallbackStr.length > 0);
  });
});

describe("settings helpers", () => {
  it("normalizes sort_order variants", () => {
    assert.equal(normalizeSortOrder("asc"), "asc");
    assert.equal(normalizeSortOrder("oldest_first"), "asc");
    assert.equal(normalizeSortOrder("OldestFirst"), "asc");
    assert.equal(normalizeSortOrder("shuffle"), "shuffle");
    assert.equal(normalizeSortOrder("Shuffle"), "shuffle");
    assert.equal(normalizeSortOrder("desc"), "desc");
    assert.equal(normalizeSortOrder("anything-else"), "desc");
  });

  it("infers error field from explicit data.field or error message", () => {
    assert.equal(inferErrorField({ field: "custom" }, "ignored"), "custom");
    assert.equal(inferErrorField(null, "invalid start_hhmm"), "night_dim.start_hhmm");
    assert.equal(inferErrorField(null, "bad end_hhmm format"), "night_dim.end_hhmm");
    assert.equal(inferErrorField(null, "unknown timezone Foo/Bar"), "timezone");
    assert.equal(inferErrorField(null, "slideshow_interval_secs out of range"), "slideshow_interval_secs");
    assert.equal(inferErrorField(null, "invalid sort_order"), "sort_order");
    assert.equal(inferErrorField(null, "night_dim.brightness_pct invalid"), "night_dim.brightness_pct");
    assert.equal(inferErrorField(null, "brightness out of range"), "brightness_pct");
    assert.equal(inferErrorField(null, "something unexpected"), null);
  });

  it("includes UTC and currentTz in timezone list", () => {
    const zones = getTimezonesList("Custom/TestZone");
    assert.ok(zones.includes("UTC"));
    assert.ok(zones.includes("Custom/TestZone"));
    assert.ok(zones.length >= 10);
  });
});

describe("wifi helpers", () => {
  it("validates SSID, PSK, and 2-letter country code", () => {
    assert.deepEqual(validateWifiInput({ ssid: "   ", psk: "secret123", country: "us" }), {
      ok: false,
      error: "Please enter a network name (SSID).",
    });

    assert.deepEqual(validateWifiInput({ ssid: "HomeNet", psk: "short", country: "US" }), {
      ok: false,
      error: "Password must be empty, 8–63 characters, or 64 hex digits.",
    });

    for (const badCountry of ["", "U", "USA", "1A", "U$"]) {
      assert.deepEqual(validateWifiInput({ ssid: "HomeNet", psk: "", country: badCountry }), {
        ok: false,
        error: "Country code must be 2 letters (e.g. US, GB, PT).",
      });
    }

    assert.deepEqual(validateWifiInput({ ssid: "  HomeNet  ", psk: "pass1234", country: "pt" }), {
      ok: true,
      value: { ssid: "HomeNet", psk: "pass1234", country: "PT" },
    });

    // 64-hex PSK is valid.
    const hex64 = "a".repeat(64);
    assert.deepEqual(validateWifiInput({ ssid: "HexNet", psk: hex64, country: "US" }), {
      ok: true,
      value: { ssid: "HexNet", psk: hex64, country: "US" },
    });

    // Open network (empty PSK) is valid.
    assert.deepEqual(validateWifiInput({ ssid: "Guest", psk: "", country: "US" }), {
      ok: true,
      value: { ssid: "Guest", psk: "", country: "US" },
    });
  });

  it("normalizes multi-network and legacy wifi payloads", () => {
    assert.deepEqual(normalizeWifiNetworks(null), []);
    assert.deepEqual(
      normalizeWifiNetworks({
        state: "connected",
        source: "data",
        ssid: "LegacyNet",
      }),
      [{ ssid: "LegacyNet", source: "data", has_psk: true, connected: true }]
    );
    assert.deepEqual(
      normalizeWifiNetworks({
        networks: [
          { ssid: "BootNet", source: "boot", has_psk: true, connected: false },
          { ssid: "HomeNet", source: "data", has_psk: false, connected: true },
        ],
      }),
      [
        { ssid: "BootNet", source: "boot", has_psk: true, connected: false },
        { ssid: "HomeNet", source: "data", has_psk: false, connected: true },
      ]
    );
  });

  it("reorders SSIDs cleanly and guards out-of-bounds moves", () => {
    assert.equal(reorderSsids(["A", "B", "C"], 0, -1), null);
    assert.equal(reorderSsids(["A", "B", "C"], 2, 1), null);
    assert.deepEqual(reorderSsids(["A", "B", "C"], 1, -1), ["B", "A", "C"]);
    assert.deepEqual(reorderSsids(["A", "B", "C"], 0, 1), ["B", "A", "C"]);
  });
});

describe("update helpers", () => {
  it("maps update states to badge classes, progress, canInstall, and busy flags", () => {
    assert.deepEqual(getUpdateUiState({ state: "idle", available: { version: "0.2.0" } }), {
      state: "idle",
      badgeClass: "",
      showProgress: false,
      progressPct: 0,
      canInstall: true,
      busy: false,
    });

    assert.deepEqual(
      getUpdateUiState({ state: "downloading", progress_pct: 142, available: { version: "0.2.0" } }),
      {
        state: "downloading",
        badgeClass: "badge-warn",
        showProgress: true,
        progressPct: 100,
        canInstall: false,
        busy: true,
      }
    );

    assert.deepEqual(getUpdateUiState({ state: "committed" }), {
      state: "committed",
      badgeClass: "badge-ok",
      showProgress: false,
      progressPct: 0,
      canInstall: false,
      busy: false,
    });

    assert.deepEqual(getUpdateUiState({ state: "rolled_back", available: { version: "0.2.0" } }), {
      state: "rolled_back",
      badgeClass: "badge-danger",
      showProgress: false,
      progressPct: 0,
      canInstall: false,
      busy: false,
    });

    assert.deepEqual(getUpdateUiState({ state: "failed", available: { version: "0.2.0" } }), {
      state: "failed",
      badgeClass: "badge-danger",
      showProgress: false,
      progressPct: 0,
      canInstall: true,
      busy: false,
    });
  });
});
