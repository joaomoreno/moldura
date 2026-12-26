import { ApiError, apiFetch } from "./api.js";

export function initWifi({ showToast }) {
  const section = document.getElementById("wifi-section");
  const stateBadge = document.getElementById("wifi-state-badge");
  const currentInfo = document.getElementById("wifi-current-info");
  const scanBtn = document.getElementById("wifi-scan-btn");
  const scanList = document.getElementById("wifi-scan-list");
  const form = document.getElementById("wifi-form");
  const ssidInput = document.getElementById("wifi-ssid");
  const pskInput = document.getElementById("wifi-psk");
  const pskToggle = document.getElementById("wifi-psk-toggle");
  const countryInput = document.getElementById("wifi-country");
  const errorEl = document.getElementById("wifi-error");
  const saveBtn = document.getElementById("wifi-save-btn");

  let available = false;

  pskToggle.addEventListener("click", () => {
    const isHidden = pskInput.type === "password";
    pskInput.type = isHidden ? "text" : "password";
    pskToggle.textContent = isHidden ? "Hide" : "Show";
  });

  countryInput.addEventListener("input", () => {
    countryInput.value = countryInput.value.toUpperCase();
  });

  async function load() {
    try {
      const data = await apiFetch("/api/wifi");
      available = true;
      section.classList.remove("hidden");
      renderWifiInfo(data);
      return true;
    } catch (err) {
      if (err instanceof ApiError && err.status === 404) {
        available = false;
        section.classList.add("hidden");
        return false;
      }
      throw err;
    }
  }

  function renderWifiInfo(data) {
    if (!data) return;
    stateBadge.textContent = data.state || "unknown";
    stateBadge.className = "badge";
    if (data.state === "connected") stateBadge.classList.add("badge-ok");
    else if (data.state === "failed") stateBadge.classList.add("badge-danger");
    else if (data.state === "setup_ap") stateBadge.classList.add("badge-warn");

    if (data.ssid) {
      const src = data.source === "boot" ? "boot partition" : data.source === "data" ? "saved settings" : data.source;
      currentInfo.textContent = `Configured network: "${data.ssid}" (${data.country || "??"}) via ${src}.`;
      if (!ssidInput.value) ssidInput.value = data.ssid;
      if (!countryInput.value && data.country) countryInput.value = data.country;
    } else {
      currentInfo.textContent = "No Wi-Fi network configured yet.";
    }
  }

  scanBtn.addEventListener("click", async () => {
    scanBtn.disabled = true;
    errorEl.classList.add("hidden");
    try {
      const networks = await apiFetch("/api/wifi/scan");
      renderScanList(Array.isArray(networks) ? networks : []);
    } catch (err) {
      errorEl.textContent = err.message || "Wi-Fi scan failed";
      errorEl.classList.remove("hidden");
    } finally {
      scanBtn.disabled = false;
    }
  });

  function renderScanList(networks) {
    scanList.replaceChildren();
    if (networks.length === 0) {
      const li = document.createElement("li");
      li.className = "muted";
      li.textContent = "No networks found.";
      scanList.appendChild(li);
      scanList.classList.remove("hidden");
      return;
    }

    for (const net of networks) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "wifi-scan-item";

      const name = document.createElement("span");
      name.textContent = net.ssid || "(hidden)";

      const meta = document.createElement("span");
      meta.className = "muted";
      const signal = typeof net.signal === "number" ? `${net.signal} dBm` : "";
      const lock = net.secure ? "🔒" : "Open";
      meta.textContent = [signal, lock].filter(Boolean).join(" · ");

      btn.append(name, meta);
      btn.addEventListener("click", () => {
        if (net.ssid) ssidInput.value = net.ssid;
        pskInput.focus();
      });

      li.appendChild(btn);
      scanList.appendChild(li);
    }
    scanList.classList.remove("hidden");
  }

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    errorEl.classList.add("hidden");

    const ssid = ssidInput.value.trim();
    const psk = pskInput.value;
    const country = countryInput.value.trim().toUpperCase();

    if (!ssid) {
      errorEl.textContent = "Please enter a network name (SSID).";
      errorEl.classList.remove("hidden");
      return;
    }
    if (!/^[A-Z]{2}$/.test(country)) {
      errorEl.textContent = "Country code must be 2 letters (e.g. US, GB, PT).";
      errorEl.classList.remove("hidden");
      return;
    }

    saveBtn.disabled = true;
    try {
      await apiFetch("/api/wifi", {
        method: "PUT",
        body: { ssid, psk, country },
      });
      if (typeof showToast === "function") {
        showToast("Wi-Fi settings saved; connecting…");
      }
      await load();
    } catch (err) {
      errorEl.textContent = err.message || "Failed to save Wi-Fi settings";
      errorEl.classList.remove("hidden");
    } finally {
      saveBtn.disabled = false;
    }
  });

  return {
    load,
    isAvailable: () => available,
  };
}
