import { ApiError, apiFetch } from "./api.js";

export function initWifi({ showToast }) {
  const section = document.getElementById("wifi-section");
  const stateBadge = document.getElementById("wifi-state-badge");
  const currentInfo = document.getElementById("wifi-current-info");
  const savedEmpty = document.getElementById("wifi-saved-empty");
  const savedList = document.getElementById("wifi-saved-list");
  const scanBtn = document.getElementById("wifi-scan-btn");
  const scanList = document.getElementById("wifi-scan-list");
  const form = document.getElementById("wifi-form");
  const ssidInput = document.getElementById("wifi-ssid");
  const pskInput = document.getElementById("wifi-psk");
  const pskToggle = document.getElementById("wifi-psk-toggle");
  const countryInput = document.getElementById("wifi-country");
  const countrySaveBtn = document.getElementById("wifi-country-save-btn");
  const errorEl = document.getElementById("wifi-error");
  const saveBtn = document.getElementById("wifi-save-btn");

  let available = false;
  let currentData = null;
  let currentNetworks = [];
  let lastScanResults = null;

  pskToggle.addEventListener("click", () => {
    const isHidden = pskInput.type === "password";
    pskInput.type = isHidden ? "text" : "password";
    pskToggle.textContent = isHidden ? "Hide" : "Show";
  });

  countryInput.addEventListener("input", () => {
    countryInput.value = countryInput.value.toUpperCase();
  });

  ssidInput.addEventListener("input", () => {
    updateSaveButtonLabel();
  });

  function updateSaveButtonLabel() {
    const typed = ssidInput.value.trim();
    const isUpdating = typed && currentNetworks.some((n) => n.source === "data" && n.ssid === typed);
    if (isUpdating) {
      saveBtn.textContent = "Update Password";
    } else if (currentNetworks.length === 0 || (currentData && currentData.state === "setup_ap")) {
      saveBtn.textContent = "Save & Connect";
    } else {
      saveBtn.textContent = "Add Network";
    }
  }

  function showError(message) {
    errorEl.textContent = message;
    errorEl.classList.remove("hidden");
  }

  function clearError() {
    errorEl.textContent = "";
    errorEl.classList.add("hidden");
  }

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
    currentData = data;
    currentNetworks = normalizeWifiNetworks(data);

    stateBadge.textContent = data.state || "unknown";
    stateBadge.className = "badge";
    if (data.state === "connected") stateBadge.classList.add("badge-ok");
    else if (data.state === "failed") stateBadge.classList.add("badge-danger");
    else if (data.state === "setup_ap") stateBadge.classList.add("badge-warn");

    const count = currentNetworks.length;
    const countrySuffix = data.country ? ` (${data.country})` : "";
    const hasConnectedSsidField = Object.prototype.hasOwnProperty.call(data, "connected_ssid");
    const connectedSsid = hasConnectedSsidField
      ? data.connected_ssid || null
      : data.state === "connected"
        ? data.ssid || null
        : null;

    if (connectedSsid) {
      const netCountText = count === 1 ? "1 network configured" : `${count} networks configured`;
      currentInfo.textContent = `Connected to "${connectedSsid}"${countrySuffix} · ${netCountText}.`;
    } else if (count === 1) {
      const only = currentNetworks[0];
      const src = only.source === "boot" ? "boot partition" : "saved settings";
      currentInfo.textContent = `1 network configured: "${only.ssid}"${countrySuffix} via ${src}.`;
    } else if (count > 1) {
      currentInfo.textContent = `${count} networks configured${countrySuffix}.`;
    } else {
      currentInfo.textContent = "No Wi-Fi network configured yet.";
    }

    if (!countryInput.value && data.country) {
      countryInput.value = data.country;
    }
    countrySaveBtn.classList.toggle("hidden", count === 0);

    renderSavedNetworks();
    if (lastScanResults) {
      renderScanList(lastScanResults);
    }
    updateSaveButtonLabel();
  }

  function renderSavedNetworks() {
    savedList.replaceChildren();
    if (currentNetworks.length === 0) {
      savedEmpty.classList.remove("hidden");
      savedList.classList.add("hidden");
      return;
    }

    savedEmpty.classList.add("hidden");
    savedList.classList.remove("hidden");

    const editableSsids = currentNetworks.filter((n) => n.source === "data").map((n) => n.ssid);

    for (const net of currentNetworks) {
      const li = document.createElement("li");
      li.className = "wifi-saved-item";
      li.dataset.ssid = net.ssid;

      const info = document.createElement("div");
      info.className = "wifi-saved-info";

      const name = document.createElement("span");
      name.className = "wifi-saved-ssid";
      name.textContent = net.ssid;

      const meta = document.createElement("div");
      meta.className = "wifi-saved-meta";

      if (net.connected) {
        const badge = document.createElement("span");
        badge.className = "badge badge-ok";
        badge.textContent = "Connected";
        meta.appendChild(badge);
      }

      if (net.source === "boot") {
        const badge = document.createElement("span");
        badge.className = "badge";
        badge.textContent = "boot";
        meta.appendChild(badge);
      }

      const sec = document.createElement("span");
      sec.textContent = net.has_psk ? "🔒 WPA" : "Open";
      meta.appendChild(sec);

      info.append(name, meta);
      li.appendChild(info);

      if (net.source === "data") {
        const actions = document.createElement("div");
        actions.className = "wifi-saved-actions";
        const editIdx = editableSsids.indexOf(net.ssid);

        if (editableSsids.length > 1) {
          const upBtn = document.createElement("button");
          upBtn.type = "button";
          upBtn.className = "btn btn-ghost btn-icon wifi-move-up";
          upBtn.textContent = "↑";
          upBtn.setAttribute("aria-label", `Move ${net.ssid} up`);
          upBtn.disabled = editIdx <= 0;
          upBtn.addEventListener("click", () => {
            handleReorder(editableSsids, editIdx, -1);
          });

          const downBtn = document.createElement("button");
          downBtn.type = "button";
          downBtn.className = "btn btn-ghost btn-icon wifi-move-down";
          downBtn.textContent = "↓";
          downBtn.setAttribute("aria-label", `Move ${net.ssid} down`);
          downBtn.disabled = editIdx === editableSsids.length - 1;
          downBtn.addEventListener("click", () => {
            handleReorder(editableSsids, editIdx, 1);
          });

          actions.append(upBtn, downBtn);
        }

        const removeBtn = document.createElement("button");
        removeBtn.type = "button";
        removeBtn.className = "btn btn-ghost btn-sm wifi-remove-btn";
        removeBtn.textContent = "Remove";
        removeBtn.setAttribute("aria-label", `Remove ${net.ssid}`);

        if (net.connected) {
          const confirmWrap = document.createElement("div");
          confirmWrap.className = "confirm-inline hidden";

          const confirmLabel = document.createElement("span");
          confirmLabel.textContent = "Disconnect?";

          const yesBtn = document.createElement("button");
          yesBtn.type = "button";
          yesBtn.className = "btn btn-danger btn-sm wifi-remove-confirm";
          yesBtn.textContent = "Yes";

          const cancelBtn = document.createElement("button");
          cancelBtn.type = "button";
          cancelBtn.className = "btn btn-ghost btn-sm wifi-remove-cancel";
          cancelBtn.textContent = "Cancel";

          removeBtn.addEventListener("click", () => {
            removeBtn.classList.add("hidden");
            confirmWrap.classList.remove("hidden");
          });
          cancelBtn.addEventListener("click", () => {
            confirmWrap.classList.add("hidden");
            removeBtn.classList.remove("hidden");
          });
          yesBtn.addEventListener("click", () => {
            handleRemove(net.ssid, yesBtn);
          });

          confirmWrap.append(confirmLabel, yesBtn, cancelBtn);
          actions.append(removeBtn, confirmWrap);
        } else {
          removeBtn.addEventListener("click", () => {
            handleRemove(net.ssid, removeBtn);
          });
          actions.appendChild(removeBtn);
        }

        li.appendChild(actions);
      }

      savedList.appendChild(li);
    }
  }

  async function handleReorder(editableSsids, index, delta) {
    const nextOrder = reorderSsids(editableSsids, index, delta);
    if (!nextOrder) return;
    clearError();
    try {
      const updated = await apiFetch("/api/wifi/networks/order", {
        method: "PUT",
        body: { ssids: nextOrder },
      });
      if (updated) renderWifiInfo(updated);
      else await load();
      if (typeof showToast === "function") {
        showToast("Wi-Fi priority updated");
      }
    } catch (err) {
      showError((err && err.message) || "Failed to update Wi-Fi priority");
    }
  }

  async function handleRemove(ssid, btn) {
    clearError();
    if (btn) btn.disabled = true;
    try {
      const updated = await apiFetch(`/api/wifi/networks?ssid=${encodeURIComponent(ssid)}`, {
        method: "DELETE",
      });
      if (updated) renderWifiInfo(updated);
      else await load();
      if (typeof showToast === "function") {
        showToast(`Removed "${ssid}"`);
      }
    } catch (err) {
      showError((err && err.message) || "Failed to remove Wi-Fi network");
      if (btn) btn.disabled = false;
    }
  }

  countrySaveBtn.addEventListener("click", async () => {
    clearError();
    const country = countryInput.value.trim().toUpperCase();
    if (!/^[A-Z]{2}$/.test(country)) {
      showError("Country code must be 2 letters (e.g. US, GB, PT).");
      return;
    }
    countrySaveBtn.disabled = true;
    try {
      const updated = await apiFetch("/api/wifi/country", {
        method: "PUT",
        body: { country },
      });
      countryInput.value = country;
      if (updated) renderWifiInfo(updated);
      else await load();
      if (typeof showToast === "function") {
        showToast(`Wi-Fi country set to ${country}`);
      }
    } catch (err) {
      showError((err && err.message) || "Failed to update country code");
    } finally {
      countrySaveBtn.disabled = false;
    }
  });

  scanBtn.addEventListener("click", async () => {
    scanBtn.disabled = true;
    clearError();
    try {
      const networks = await apiFetch("/api/wifi/scan");
      lastScanResults = Array.isArray(networks) ? networks : [];
      renderScanList(lastScanResults);
    } catch (err) {
      showError((err && err.message) || "Wi-Fi scan failed");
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

    const savedSet = new Set(currentNetworks.map((n) => n.ssid));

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
      const savedTag = net.ssid && savedSet.has(net.ssid) ? "Saved" : "";
      meta.textContent = [savedTag, signal, lock].filter(Boolean).join(" · ");

      btn.append(name, meta);
      btn.addEventListener("click", () => {
        if (net.ssid) ssidInput.value = net.ssid;
        updateSaveButtonLabel();
        pskInput.focus();
      });

      li.appendChild(btn);
      scanList.appendChild(li);
    }
    scanList.classList.remove("hidden");
  }

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    clearError();

    const validation = validateWifiInput({
      ssid: ssidInput.value,
      psk: pskInput.value,
      country: countryInput.value,
    });
    if (!validation.ok) {
      showError(validation.error);
      return;
    }

    const { ssid, psk, country } = validation.value;
    const wasEmpty = currentNetworks.length === 0;
    const wasSetupAp = Boolean(currentData && currentData.state === "setup_ap");
    const wasExisting = currentNetworks.some((n) => n.source === "data" && n.ssid === ssid);

    saveBtn.disabled = true;
    try {
      const updated = await apiFetch("/api/wifi/networks", {
        method: "POST",
        body: { ssid, psk, country },
      });
      ssidInput.value = "";
      pskInput.value = "";
      pskInput.type = "password";
      pskToggle.textContent = "Show";

      if (updated) renderWifiInfo(updated);
      else await load();

      if (typeof showToast === "function") {
        if (wasExisting) {
          showToast(`Updated password for "${ssid}"`);
        } else if (wasEmpty || wasSetupAp) {
          showToast("Wi-Fi settings saved; connecting…");
        } else {
          showToast(`Added Wi-Fi network "${ssid}"`);
        }
      }
    } catch (err) {
      showError((err && err.message) || "Failed to save Wi-Fi settings");
    } finally {
      saveBtn.disabled = false;
    }
  });

  return {
    load,
    isAvailable: () => available,
  };
}

export function normalizeWifiNetworks(data) {
  if (!data) return [];
  if (Array.isArray(data.networks)) {
    return data.networks
      .filter((n) => n && typeof n.ssid === "string" && n.ssid.length > 0)
      .map((n) => ({
        ssid: n.ssid,
        source: n.source || "data",
        has_psk: Boolean(n.has_psk),
        connected: Boolean(n.connected),
      }));
  }
  if (typeof data.ssid === "string" && data.ssid.length > 0) {
    return [
      {
        ssid: data.ssid,
        source: data.source || "data",
        has_psk: true,
        connected: data.state === "connected",
      },
    ];
  }
  return [];
}

export function reorderSsids(ssids, index, delta) {
  if (!Array.isArray(ssids)) return null;
  const target = index + delta;
  if (index < 0 || index >= ssids.length || target < 0 || target >= ssids.length) {
    return null;
  }
  const copy = [...ssids];
  const [item] = copy.splice(index, 1);
  copy.splice(target, 0, item);
  return copy;
}

export function validateWifiInput({ ssid, psk, country }) {
  const cleanSsid = typeof ssid === "string" ? ssid.trim() : "";
  const cleanPsk = typeof psk === "string" ? psk : "";
  const cleanCountry = typeof country === "string" ? country.trim().toUpperCase() : "";

  if (!cleanSsid) {
    return { ok: false, error: "Please enter a network name (SSID)." };
  }
  if (cleanPsk.length > 0) {
    const isHex64 = /^[0-9a-fA-F]{64}$/.test(cleanPsk);
    const isPassphrase = cleanPsk.length >= 8 && cleanPsk.length <= 63;
    if (!isHex64 && !isPassphrase) {
      return { ok: false, error: "Password must be empty, 8–63 characters, or 64 hex digits." };
    }
  }
  if (!/^[A-Z]{2}$/.test(cleanCountry)) {
    return { ok: false, error: "Country code must be 2 letters (e.g. US, GB, PT)." };
  }
  return {
    ok: true,
    value: { ssid: cleanSsid, psk: cleanPsk, country: cleanCountry },
  };
}
