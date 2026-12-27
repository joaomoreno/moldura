import zlib from "node:zlib";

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

export function makePng(width, height, rgb = [45, 110, 210]) {
  const raw = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y++) {
    const rowStart = y * (width * 3 + 1);
    raw[rowStart] = 0;
    for (let x = 0; x < width; x++) {
      const px = rowStart + 1 + x * 3;
      raw[px] = rgb[0];
      raw[px + 1] = rgb[1];
      raw[px + 2] = rgb[2];
    }
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk("IHDR", ihdr),
    pngChunk("IDAT", zlib.deflateSync(raw)),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

export const SAMPLE_PNG_BYTES = makePng(64, 48, [30, 120, 210]);
export const SAMPLE_THUMB_BYTES = makePng(32, 32, [30, 120, 210]);

export function defaultConfig() {
  return {
    slideshow_interval_secs: 10,
    sort_order: "desc",
    brightness_pct: 100,
    night_dim: {
      enabled: false,
      start_hhmm: "22:00",
      end_hhmm: "07:00",
      brightness_pct: 15,
    },
    timezone: "UTC",
    updates: {
      auto_check: true,
      auto_install: false,
    },
  };
}

export function defaultStatus(overrides = {}) {
  return {
    display: { width: 800, height: 480, rotation_deg: 0 },
    display_known: true,
    photo_count: 0,
    storage_total_bytes: 16 * 1024 * 1024 * 1024,
    storage_free_bytes: 12 * 1024 * 1024 * 1024,
    uptime_secs: 125,
    hostname: "moldura",
    network: {
      state: "connected",
      interface: "eth0",
      ip: "192.168.1.42",
      hostname: "moldura",
    },
    data_status: "ok",
    time_synced: true,
    undervoltage_detected: false,
    version: "0.1.1",
    ...overrides,
  };
}

export async function setupMockApi(page, overrides = {}) {
  const pageErrors = [];
  const cspViolations = [];

  page.on("pageerror", (err) => pageErrors.push(err.message));
  await page.addInitScript(() => {
    window.__molduraCspViolations = [];
    document.addEventListener("securitypolicyviolation", (e) => {
      window.__molduraCspViolations.push(`${e.violatedDirective}:${e.blockedURI}`);
    });
  });

  const state = {
    session: overrides.session ?? { pin_required: false, authenticated: true },
    config: overrides.config ?? defaultConfig(),
    status: overrides.status ?? defaultStatus(),
    photos: overrides.photos ?? [],
    wifi: overrides.wifi ?? null,
    update: overrides.update ?? null,
    exportAvailable: overrides.exportAvailable ?? false,
  };

  await page.route(/\/api\/session$/, async (route) => {
    if (overrides.onSession) {
      return overrides.onSession(route, state);
    }
    if (state.session === 404) {
      return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":"not found"}' });
    }
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(state.session),
    });
  });

  await page.route(/\/api\/config$/, async (route) => {
    if (overrides.onConfig) {
      return overrides.onConfig(route, state);
    }
    if (route.request().method() === "PUT") {
      state.config = JSON.parse(route.request().postData() || "{}");
    }
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(state.config),
    });
  });

  await page.route(/\/api\/status$/, async (route) => {
    if (overrides.onStatus) {
      return overrides.onStatus(route, state);
    }
    return route.fulfill({
      status: 200,
      contentType: "application/json",
      body: JSON.stringify(state.status),
    });
  });

  await page.route(/\/api\/photos(\?.*)?$/, async (route) => {
    if (overrides.onPhotos) {
      return overrides.onPhotos(route, state);
    }
    const req = route.request();
    if (req.method() === "GET") {
      const url = new URL(req.url());
      const order = url.searchParams.get("order") || "desc";
      const sorted = [...state.photos].sort((a, b) =>
        order === "asc"
          ? a.taken_at.localeCompare(b.taken_at)
          : b.taken_at.localeCompare(a.taken_at)
      );
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify(sorted),
      });
    }
    return route.fallback();
  });

  await page.route(/\/api\/photos\/[^/]+$/, async (route) => {
    if (overrides.onPhotoItem) {
      return overrides.onPhotoItem(route, state);
    }
    if (route.request().method() === "DELETE") {
      const id = route.request().url().split("/").pop();
      state.photos = state.photos.filter((p) => p.id !== id);
      state.status.photo_count = state.photos.length;
      return route.fulfill({ status: 204 });
    }
    return route.fallback();
  });

  await page.route(/^https?:\/\/[^/]+\/photos\/[^/]+$/, async (route) => {
    return route.fulfill({ status: 200, contentType: "image/png", body: SAMPLE_PNG_BYTES });
  });

  await page.route(/^https?:\/\/[^/]+\/thumbs\/[^/]+$/, async (route) => {
    return route.fulfill({ status: 200, contentType: "image/png", body: SAMPLE_THUMB_BYTES });
  });

  await page.route(/\/api\/wifi(\/.*)?$/, async (route) => {
    if (overrides.onWifi) {
      return overrides.onWifi(route, state);
    }
    if (!state.wifi) {
      return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":"not found"}' });
    }
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(state.wifi) });
  });

  await page.route(/\/api\/update(\/.*)?$/, async (route) => {
    if (overrides.onUpdate) {
      return overrides.onUpdate(route, state);
    }
    if (!state.update) {
      return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":"not found"}' });
    }
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(state.update) });
  });

  await page.route(/\/api\/export\.zip$/, async (route) => {
    if (!state.exportAvailable) {
      return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":"not found"}' });
    }
    return route.fulfill({ status: 200, contentType: "application/zip", body: Buffer.from("PK\x05\x06" + "\x00".repeat(18), "latin1") });
  });

  return {
    state,
    assertClean: async () => {
      const violations = await page.evaluate(() => window.__molduraCspViolations || []);
      return { pageErrors, cspViolations: [...cspViolations, ...violations] };
    },
  };
}
