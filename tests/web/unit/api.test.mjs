import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";

import {
  ApiError,
  apiFetch,
  formatBytes,
  formatDuration,
  setUnauthorizedHandler,
} from "../../../web/api.js";

const originalFetch = globalThis.fetch;

afterEach(() => {
  globalThis.fetch = originalFetch;
  setUnauthorizedHandler(null);
});

describe("formatBytes", () => {
  it("returns '-' for invalid or negative inputs", () => {
    assert.equal(formatBytes(-1), "-");
    assert.equal(formatBytes(Number.NaN), "-");
    assert.equal(formatBytes(Number.POSITIVE_INFINITY), "-");
    assert.equal(formatBytes("1024"), "-");
    assert.equal(formatBytes(null), "-");
  });

  it("formats bytes, KB, MB, GB, and TB with expected precision", () => {
    assert.equal(formatBytes(0), "0 B");
    assert.equal(formatBytes(512), "512 B");
    assert.equal(formatBytes(1024), "1.0 KB");
    assert.equal(formatBytes(1536), "1.5 KB");
    assert.equal(formatBytes(100 * 1024), "100 KB");
    assert.equal(formatBytes(5 * 1024 * 1024), "5.0 MB");
    assert.equal(formatBytes(2.5 * 1024 * 1024 * 1024), "2.5 GB");
    assert.equal(formatBytes(3 * 1024 * 1024 * 1024 * 1024), "3.0 TB");
  });
});

describe("formatDuration", () => {
  it("returns '-' for invalid or negative inputs", () => {
    assert.equal(formatDuration(-5), "-");
    assert.equal(formatDuration(Number.NaN), "-");
    assert.equal(formatDuration(Number.POSITIVE_INFINITY), "-");
    assert.equal(formatDuration("60"), "-");
  });

  it("formats seconds, minutes, hours, and days", () => {
    assert.equal(formatDuration(0), "0s");
    assert.equal(formatDuration(45.9), "45s");
    assert.equal(formatDuration(65), "1m 5s");
    assert.equal(formatDuration(3661), "1h 1m");
    assert.equal(formatDuration(86400 + 7200 + 180), "1d 2h 3m");
  });
});

describe("ApiError", () => {
  it("extends Error and preserves status and data", () => {
    const payload = { error: "bad field", field: "timezone" };
    const err = new ApiError(400, "bad field", payload);
    assert.ok(err instanceof Error);
    assert.equal(err.name, "ApiError");
    assert.equal(err.status, 400);
    assert.equal(err.message, "bad field");
    assert.deepEqual(err.data, payload);
  });
});

describe("apiFetch", () => {
  it("sends same-origin credentials and serializes plain object bodies as JSON", async () => {
    let seenUrl;
    let seenInit;
    globalThis.fetch = async (url, init) => {
      seenUrl = url;
      seenInit = init;
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    };

    const result = await apiFetch("/api/config", {
      method: "PUT",
      body: { brightness_pct: 80 },
    });

    assert.equal(seenUrl, "/api/config");
    assert.equal(seenInit.credentials, "same-origin");
    assert.equal(seenInit.headers.get("Content-Type"), "application/json");
    assert.equal(seenInit.body, JSON.stringify({ brightness_pct: 80 }));
    assert.deepEqual(result, { ok: true });
  });

  it("preserves caller Content-Type header and leaves FormData untouched", async () => {
    const seen = [];
    globalThis.fetch = async (_url, init) => {
      seen.push(init);
      return new Response(null, { status: 204 });
    };

    await apiFetch("/api/custom", {
      method: "POST",
      headers: { "Content-Type": "application/merge-patch+json" },
      body: { a: 1 },
    });
    assert.equal(seen[0].headers.get("Content-Type"), "application/merge-patch+json");

    const form = new FormData();
    form.append("hello", "world");
    const res = await apiFetch("/api/upload", { method: "POST", body: form });
    assert.equal(res, null);
    assert.equal(seen[1].headers.has("Content-Type"), false);
    assert.equal(seen[1].body, form);
  });

  it("handles malformed JSON and non-JSON error responses gracefully", async () => {
    globalThis.fetch = async () =>
      new Response("{not json", {
        status: 500,
        headers: { "content-type": "application/json" },
      });

    await assert.rejects(
      () => apiFetch("/api/status"),
      (err) => err instanceof ApiError && err.status === 500 && err.message === "Request failed (500)" && err.data === null
    );

    globalThis.fetch = async () =>
      new Response("plain text failure", {
        status: 400,
        headers: { "content-type": "text/plain" },
      });

    await assert.rejects(
      () => apiFetch("/api/status"),
      (err) =>
        err instanceof ApiError &&
        err.status === 400 &&
        err.message === "plain text failure" &&
        err.data?.error === "plain text failure"
    );
  });

  it("triggers unauthorized handler on 401 except for /api/session", async () => {
    let calls = 0;
    setUnauthorizedHandler(() => {
      calls += 1;
    });

    globalThis.fetch = async () =>
      new Response(JSON.stringify({ error: "unauthorized" }), {
        status: 401,
        headers: { "content-type": "application/json" },
      });

    await assert.rejects(() => apiFetch("/api/session", { method: "POST", body: { pin: "0000" } }), ApiError);
    assert.equal(calls, 0);

    await assert.rejects(() => apiFetch("/api/photos"), ApiError);
    assert.equal(calls, 1);
  });
});
