import { ApiError, apiFetch, formatBytes, formatDuration } from "./api.js";

const FALLBACK_TIMEZONES = [
  "UTC",
  "America/New_York",
  "America/Chicago",
  "America/Denver",
  "America/Los_Angeles",
  "America/Sao_Paulo",
  "Europe/London",
  "Europe/Lisbon",
  "Europe/Paris",
  "Europe/Berlin",
  "Europe/Madrid",
  "Asia/Tokyo",
  "Asia/Seoul",
  "Asia/Singapore",
  "Australia/Sydney",
];

export function getTimezonesList(currentTz) {
  let zones = [];
  if (typeof Intl.supportedValuesOf === "function") {
    try {
      zones = Intl.supportedValuesOf("timeZone");
    } catch {
      zones = [];
    }
  }
  if (!zones || zones.length === 0) {
    zones = [...FALLBACK_TIMEZONES];
  }
  const set = new Set(zones);
  set.add("UTC");
  const browserTz = getBrowserTimezone();
  if (browserTz) set.add(browserTz);
  if (currentTz) set.add(currentTz);
  return Array.from(set);
}

function getBrowserTimezone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch {
    return "";
  }
}

export function initSettings({ showToast, onStatusLoaded }) {
  const form = document.getElementById("settings-form");
  const intervalInput = document.getElementById("cfg-interval");
  const sortSelect = document.getElementById("cfg-sort");
  const brightnessInput = document.getElementById("cfg-brightness");
  const brightnessVal = document.getElementById("cfg-brightness-val");
  const nightEnabled = document.getElementById("cfg-night-enabled");
  const nightStart = document.getElementById("cfg-night-start");
  const nightEnd = document.getElementById("cfg-night-end");
  const nightBrightness = document.getElementById("cfg-night-brightness");
  const nightBrightnessVal = document.getElementById("cfg-night-brightness-val");
  const tzSelect = document.getElementById("cfg-timezone");
  const tzSuggestion = document.getElementById("tz-suggestion");
  const tzSuggestionText = document.getElementById("tz-suggestion-text");
  const tzApplyBtn = document.getElementById("tz-apply-btn");
  const formErrorEl = document.getElementById("settings-form-error");

  const autoCheckEl = document.getElementById("cfg-auto-check");
  const autoInstallEl = document.getElementById("cfg-auto-install");

  const headerHostname = document.getElementById("header-hostname");
  const displayUnknownBanner = document.getElementById("display-unknown-banner");
  const dataStatusBanner = document.getElementById("data-status-banner");
  const undervoltageBanner = document.getElementById("undervoltage-banner");

  const stDisplay = document.getElementById("st-display");
  const stPhotos = document.getElementById("st-photos");
  const stStorage = document.getElementById("st-storage");
  const stHostname = document.getElementById("st-hostname");
  const stIp = document.getElementById("st-ip");
  const stNetwork = document.getElementById("st-network");
  const stData = document.getElementById("st-data");
  const stTime = document.getElementById("st-time");
  const stUptime = document.getElementById("st-uptime");
  const stVersion = document.getElementById("st-version");
  const statusRefreshBtn = document.getElementById("status-refresh-btn");

  let currentConfig = {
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

  let currentDisplay = { width: 1920, height: 1080 };
  let saveTimer = null;

  function populateTimezones(selectedTz) {
    const zones = getTimezonesList(selectedTz);
    const fragment = document.createDocumentFragment();
    for (const tz of zones) {
      const opt = document.createElement("option");
      opt.value = tz;
      opt.textContent = tz;
      fragment.appendChild(opt);
    }
    tzSelect.replaceChildren(fragment);
    tzSelect.value = selectedTz || "UTC";
  }

  function updateTimezoneSuggestion() {
    const browserTz = getBrowserTimezone();
    const show = currentConfig.timezone === "UTC" && browserTz && browserTz !== "UTC";
    tzSuggestion.classList.toggle("hidden", !show);
    if (show) {
      tzSuggestionText.textContent = `Your browser timezone is ${browserTz}.`;
    }
  }

  function applyConfigToUi(cfg) {
    currentConfig = {
      ...currentConfig,
      ...cfg,
      night_dim: { ...currentConfig.night_dim, ...(cfg.night_dim || {}) },
      updates: { ...currentConfig.updates, ...(cfg.updates || {}) },
    };

    intervalInput.value = String(currentConfig.slideshow_interval_secs ?? 10);
    sortSelect.value = normalizeSortOrder(currentConfig.sort_order);
    brightnessInput.value = String(currentConfig.brightness_pct ?? 100);
    brightnessVal.textContent = `${brightnessInput.value}%`;

    nightEnabled.checked = Boolean(currentConfig.night_dim.enabled);
    nightStart.value = currentConfig.night_dim.start_hhmm || "22:00";
    nightEnd.value = currentConfig.night_dim.end_hhmm || "07:00";
    nightBrightness.value = String(currentConfig.night_dim.brightness_pct ?? 15);
    nightBrightnessVal.textContent = `${nightBrightness.value}%`;

    populateTimezones(currentConfig.timezone || "UTC");
    updateTimezoneSuggestion();

    autoCheckEl.checked = currentConfig.updates.auto_check !== false;
    autoInstallEl.checked = Boolean(currentConfig.updates.auto_install);
  }

  function readConfigFromUi() {
    const interval = Number.parseInt(intervalInput.value, 10);
    const brightness = Number.parseInt(brightnessInput.value, 10);
    const nightPct = Number.parseInt(nightBrightness.value, 10);

    return {
      slideshow_interval_secs: Number.isFinite(interval) ? interval : currentConfig.slideshow_interval_secs,
      sort_order: sortSelect.value || "desc",
      brightness_pct: Number.isFinite(brightness) ? brightness : currentConfig.brightness_pct,
      night_dim: {
        enabled: nightEnabled.checked,
        start_hhmm: nightStart.value.trim(),
        end_hhmm: nightEnd.value.trim(),
        brightness_pct: Number.isFinite(nightPct) ? nightPct : currentConfig.night_dim.brightness_pct,
      },
      timezone: tzSelect.value || "UTC",
      updates: {
        auto_check: autoCheckEl.checked,
        auto_install: autoInstallEl.checked,
      },
    };
  }

  function clearErrors() {
    formErrorEl.classList.add("hidden");
    formErrorEl.textContent = "";
    for (const el of form.querySelectorAll("[data-error-for]")) {
      el.classList.add("hidden");
      el.textContent = "";
    }
    for (const el of form.querySelectorAll(".is-invalid")) {
      el.classList.remove("is-invalid");
    }
  }

  function showFieldError(fieldName, message) {
    const errEl = fieldName ? form.querySelector(`[data-error-for="${fieldName}"]`) : null;
    const inputEl = fieldName ? form.querySelector(`[name="${fieldName}"]`) : null;
    if (errEl) {
      errEl.textContent = message;
      errEl.classList.remove("hidden");
      if (inputEl) inputEl.classList.add("is-invalid");
    } else {
      formErrorEl.textContent = message;
      formErrorEl.classList.remove("hidden");
    }
  }

  async function saveNow() {
    clearErrors();
    const payload = readConfigFromUi();
    try {
      const saved = await apiFetch("/api/config", {
        method: "PUT",
        body: payload,
      });
      if (saved) applyConfigToUi(saved);
      if (typeof showToast === "function") showToast("Settings saved");
    } catch (err) {
      if (err instanceof ApiError && err.status === 400) {
        const field = inferErrorField(err.data, err.message);
        showFieldError(field, err.message);
      } else {
        showFieldError(null, (err && err.message) || "Failed to save settings");
      }
    }
  }

  function scheduleSave() {
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      saveTimer = null;
      saveNow();
    }, 400);
  }

  brightnessInput.addEventListener("input", () => {
    brightnessVal.textContent = `${brightnessInput.value}%`;
    scheduleSave();
  });

  nightBrightness.addEventListener("input", () => {
    nightBrightnessVal.textContent = `${nightBrightness.value}%`;
    scheduleSave();
  });

  for (const el of [intervalInput, sortSelect, nightEnabled, nightStart, nightEnd, tzSelect]) {
    el.addEventListener("change", scheduleSave);
  }
  for (const el of [intervalInput, nightStart, nightEnd]) {
    el.addEventListener("input", scheduleSave);
  }
  for (const el of [autoCheckEl, autoInstallEl]) {
    el.addEventListener("change", scheduleSave);
  }

  tzApplyBtn.addEventListener("click", () => {
    const browserTz = getBrowserTimezone();
    if (!browserTz) return;
    populateTimezones(browserTz);
    tzSelect.value = browserTz;
    saveNow();
  });

  form.addEventListener("submit", (e) => {
    e.preventDefault();
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    saveNow();
  });

  async function loadConfig() {
    const cfg = await apiFetch("/api/config");
    if (cfg) applyConfigToUi(cfg);
  }

  async function loadStatus() {
    const st = await apiFetch("/api/status");
    if (!st) return null;

    if (st.hostname) {
      headerHostname.textContent = st.hostname;
      headerHostname.classList.remove("hidden");
    }

    displayUnknownBanner.classList.toggle("hidden", st.display_known !== false);

    if (st.data_status === "readonly") {
      dataStatusBanner.textContent = "Storage is mounted read-only. Photo uploads and settings changes cannot be saved.";
      dataStatusBanner.classList.remove("hidden");
    } else if (st.data_status === "failed") {
      dataStatusBanner.textContent = "Data partition failed to mount. Check storage device health.";
      dataStatusBanner.classList.remove("hidden");
    } else {
      dataStatusBanner.classList.add("hidden");
    }

    if (undervoltageBanner) {
      undervoltageBanner.classList.toggle("hidden", st.undervoltage_detected !== true);
    }

    const disp = st.display || {};
    if (disp.width > 0 && disp.height > 0) {
      currentDisplay = { width: disp.width, height: disp.height };
    }
    const rot = disp.rotation_deg ? ` (${disp.rotation_deg}°)` : "";
    const knownSuffix = st.display_known === false ? " (default)" : "";
    stDisplay.textContent = disp.width && disp.height ? `${disp.width} × ${disp.height}${rot}${knownSuffix}` : "-";

    stPhotos.textContent = typeof st.photo_count === "number" ? String(st.photo_count) : "-";
    if (typeof st.storage_free_bytes === "number" && typeof st.storage_total_bytes === "number") {
      stStorage.textContent = `${formatBytes(st.storage_free_bytes)} free of ${formatBytes(st.storage_total_bytes)}`;
    } else {
      stStorage.textContent = "-";
    }

    stHostname.textContent = st.hostname || "-";
    const net = st.network || {};
    stIp.textContent = net.ip || "-";
    const netParts = [net.state || "unknown"];
    if (net.interface) netParts.push(net.interface);
    if (net.ssid) netParts.push(`"${net.ssid}"`);
    stNetwork.textContent = netParts.join(" · ");

    stData.textContent = st.data_status || "unknown";
    stTime.textContent = st.time_synced ? "Synced" : "Not synced yet";
    stUptime.textContent = formatDuration(st.uptime_secs);
    stVersion.textContent = st.version || "-";

    if (typeof onStatusLoaded === "function") {
      onStatusLoaded(st);
    }
    return st;
  }

  statusRefreshBtn.addEventListener("click", () => {
    loadStatus().catch((err) => {
      if (typeof showToast === "function") showToast(err.message || "Failed to refresh status");
    });
  });

  return {
    loadConfig,
    loadStatus,
    getTimezone: () => currentConfig.timezone || "UTC",
    getDisplaySize: () => ({ ...currentDisplay }),
  };
}

export function inferErrorField(data, message) {
  if (data && typeof data.field === "string") return data.field;
  const msg = (message || "").toLowerCase();
  if (msg.includes("start_hhmm")) return "night_dim.start_hhmm";
  if (msg.includes("end_hhmm")) return "night_dim.end_hhmm";
  if (msg.includes("timezone")) return "timezone";
  if (msg.includes("slideshow_interval")) return "slideshow_interval_secs";
  if (msg.includes("sort_order")) return "sort_order";
  if (msg.includes("night_dim.brightness")) return "night_dim.brightness_pct";
  if (msg.includes("brightness")) return "brightness_pct";
  return null;
}

export function normalizeSortOrder(value) {
  if (value === "asc" || value === "oldest_first" || value === "OldestFirst") return "asc";
  if (value === "shuffle" || value === "Shuffle") return "shuffle";
  return "desc";
}
