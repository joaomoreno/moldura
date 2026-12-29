import { ApiError, apiFetch, setUnauthorizedHandler } from "./api.js";
import { initGallery } from "./gallery.js";
import { initSettings } from "./settings.js";
import { initUpdate } from "./update.js";
import { initUpload } from "./upload.js";
import { initWifi } from "./wifi.js";

const pinScreen = document.getElementById("pin-screen");
const pinForm = document.getElementById("pin-form");
const pinInput = document.getElementById("pin-input");
const pinError = document.getElementById("pin-error");
const pinSubmit = document.getElementById("pin-submit");

const appShell = document.getElementById("app-shell");
const logoutBtn = document.getElementById("logout-btn");
const setupApBanner = document.getElementById("setup-ap-banner");
const setupApGoWifi = document.getElementById("setup-ap-go-wifi");
const exportSection = document.getElementById("export-section");
const toastEl = document.getElementById("toast");

const tabButtons = Array.from(document.querySelectorAll(".tab[data-tab]"));
const tabPanels = {
  photos: document.getElementById("tab-photos"),
  settings: document.getElementById("tab-settings"),
  system: document.getElementById("tab-system"),
};

let toastTimer = null;
let autoFocusedSetupAp = false;

function showToast(message) {
  if (!message) return;
  toastEl.textContent = message;
  toastEl.classList.remove("hidden");
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    toastEl.classList.add("hidden");
    toastTimer = null;
  }, 3200);
}

function selectTab(tabName) {
  for (const btn of tabButtons) {
    const active = btn.dataset.tab === tabName;
    btn.classList.toggle("is-active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
  }
  for (const [name, panel] of Object.entries(tabPanels)) {
    panel.classList.toggle("hidden", name !== tabName);
  }
}

for (const btn of tabButtons) {
  btn.addEventListener("click", () => {
    selectTab(btn.dataset.tab);
  });
}

setupApGoWifi.addEventListener("click", () => {
  selectTab("system");
});

const settings = initSettings({
  showToast,
  onStatusLoaded: (st) => {
    const isSetupAp = Boolean(st && st.network && st.network.state === "setup_ap");
    setupApBanner.classList.toggle("hidden", !isSetupAp);
    if (isSetupAp && !autoFocusedSetupAp) {
      autoFocusedSetupAp = true;
      selectTab("system");
    }
  },
});

const gallery = initGallery({
  getTimezone: settings.getTimezone,
  onPhotosChanged: () => settings.loadStatus().catch(() => {}),
  showToast,
});

initUpload({
  getDisplaySize: settings.getDisplaySize,
  getTimezone: settings.getTimezone,
  onUploadComplete: async () => {
    await Promise.allSettled([gallery.load(), settings.loadStatus()]);
  },
  showToast,
});

const wifi = initWifi({ showToast });
const update = initUpdate({ showToast });

function showPinScreen(message = "") {
  update.stopPolling();
  appShell.classList.add("hidden");
  pinScreen.classList.remove("hidden");
  pinInput.value = "";
  if (message) {
    pinError.textContent = message;
    pinError.classList.remove("hidden");
  } else {
    pinError.classList.add("hidden");
  }
  pinInput.focus();
}

function showAppShell(pinRequired) {
  pinScreen.classList.add("hidden");
  appShell.classList.remove("hidden");
  logoutBtn.classList.toggle("hidden", !pinRequired);
}

setUnauthorizedHandler(() => {
  showPinScreen("Session expired. Enter your PIN.");
});

pinForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  pinError.classList.add("hidden");
  const pin = pinInput.value;
  if (!pin) return;

  pinSubmit.disabled = true;
  try {
    await apiFetch("/api/session", {
      method: "POST",
      body: { pin },
    });
    pinInput.value = "";
    await loadAuthenticatedApp(true);
  } catch (err) {
    if (err instanceof ApiError && err.status === 429) {
      pinError.textContent = "Too many failed attempts. Please wait and try again.";
    } else if (err instanceof ApiError && err.status === 401) {
      pinError.textContent = "Incorrect PIN.";
    } else {
      pinError.textContent = (err && err.message) || "Unlock failed.";
    }
    pinError.classList.remove("hidden");
    pinInput.select();
  } finally {
    pinSubmit.disabled = false;
  }
});

logoutBtn.addEventListener("click", async () => {
  try {
    await apiFetch("/api/session", { method: "DELETE" });
  } catch {
    // Ignore errors and return to PIN screen anyway.
  }
  showPinScreen();
});

async function detectExport() {
  try {
    const res = await fetch("/api/export.zip", {
      method: "HEAD",
      credentials: "same-origin",
    });
    if (res.status === 401) {
      showPinScreen("Session expired. Enter your PIN.");
      return;
    }
    exportSection.classList.toggle("hidden", res.status === 404);
  } catch {
    exportSection.classList.add("hidden");
  }
}

async function loadAuthenticatedApp(pinRequired) {
  showAppShell(pinRequired);
  await Promise.allSettled([
    settings.loadConfig(),
    settings.loadStatus(),
    gallery.load(),
    wifi.load(),
    update.load(),
    detectExport(),
  ]);
}

async function bootstrap() {
  try {
    const session = await apiFetch("/api/session");
    if (session && session.pin_required && !session.authenticated) {
      showPinScreen();
      return;
    }
    await loadAuthenticatedApp(Boolean(session && session.pin_required));
  } catch (err) {
    if (err instanceof ApiError && err.status === 404) {
      await loadAuthenticatedApp(false);
      return;
    }
    showAppShell(false);
    showToast((err && err.message) || "Failed to connect to frame");
  }
}

bootstrap();
