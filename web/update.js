import { ApiError, apiFetch, formatBytes, triggerUnauthorized } from "./api.js";

const ACTIVE_STATES = new Set(["checking", "downloading", "verifying", "installing", "rebooting"]);

export function initUpdate({ showToast }) {
  const section = document.getElementById("update-section");
  const stateBadge = document.getElementById("update-state-badge");
  const currentVersionEl = document.getElementById("update-current-version");
  const slotEl = document.getElementById("update-slot");
  const lastCheckEl = document.getElementById("update-last-check");
  const availBox = document.getElementById("update-available-box");
  const availTitle = document.getElementById("update-avail-title");
  const availNotes = document.getElementById("update-avail-notes");
  const availSize = document.getElementById("update-avail-size");
  const progressWrap = document.getElementById("update-progress-wrap");
  const progressBar = document.getElementById("update-progress-bar");
  const progressLabel = document.getElementById("update-progress-label");
  const messageEl = document.getElementById("update-message");
  const errorEl = document.getElementById("update-error");
  const checkBtn = document.getElementById("update-check-btn");
  const installBtn = document.getElementById("update-install-btn");
  const rebootWarn = document.getElementById("update-reboot-warn");

  const manualForm = document.getElementById("manual-update-form");
  const manualFileInput = document.getElementById("manual-update-file");
  const manualProgressWrap = document.getElementById("manual-update-progress-wrap");
  const manualProgressBar = document.getElementById("manual-update-progress-bar");
  const manualProgressLabel = document.getElementById("manual-update-progress-label");
  const manualBtn = document.getElementById("manual-update-btn");

  let pollTimer = null;

  function stopPolling() {
    if (pollTimer) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
  }

  function schedulePolling() {
    stopPolling();
    pollTimer = setTimeout(() => {
      load().catch(() => {});
    }, 2000);
  }

  async function load() {
    try {
      const data = await apiFetch("/api/update");
      section.classList.remove("hidden");
      render(data);
      return true;
    } catch (err) {
      if (err instanceof ApiError && err.status === 404) {
        stopPolling();
        section.classList.add("hidden");
        return false;
      }
      throw err;
    }
  }

  function render(data) {
    if (!data) return;
    const ui = getUpdateUiState(data);
    const { state } = ui;

    stateBadge.textContent = state;
    stateBadge.className = ui.badgeClass ? `badge ${ui.badgeClass}` : "badge";

    currentVersionEl.textContent = data.current_version || "-";
    slotEl.textContent = data.slot || "-";
    if (data.last_check_at) {
      const d = new Date(data.last_check_at);
      lastCheckEl.textContent = Number.isNaN(d.getTime()) ? data.last_check_at : d.toLocaleString();
    } else {
      lastCheckEl.textContent = "Never";
    }

    if (data.available) {
      availBox.classList.remove("hidden");
      availTitle.textContent = `Update available: v${data.available.version}`;
      availNotes.textContent = data.available.notes || "";
      availSize.textContent =
        typeof data.available.size === "number" ? `Download size: ${formatBytes(data.available.size)}` : "";
    } else {
      availBox.classList.add("hidden");
    }

    progressWrap.classList.toggle("hidden", !ui.showProgress);
    if (ui.showProgress) {
      progressBar.style.width = `${ui.progressPct}%`;
      progressLabel.textContent = `${state} (${ui.progressPct}%)`;
    }

    if (data.message) {
      messageEl.textContent = data.message;
      messageEl.classList.remove("hidden");
    } else {
      messageEl.classList.add("hidden");
    }

    if (data.last_error) {
      errorEl.textContent = data.last_error;
      errorEl.classList.remove("hidden");
    } else {
      errorEl.classList.add("hidden");
    }

    installBtn.classList.toggle("hidden", !ui.canInstall);
    rebootWarn.classList.toggle("hidden", !ui.canInstall);

    checkBtn.disabled = ui.busy;
    installBtn.disabled = ui.busy;

    if (ui.busy) {
      schedulePolling();
    } else {
      stopPolling();
    }
  }

  checkBtn.addEventListener("click", async () => {
    checkBtn.disabled = true;
    errorEl.classList.add("hidden");
    try {
      await apiFetch("/api/update/check", { method: "POST" });
      await load();
      schedulePolling();
    } catch (err) {
      errorEl.textContent = err.message || "Update check failed";
      errorEl.classList.remove("hidden");
      checkBtn.disabled = false;
    }
  });

  installBtn.addEventListener("click", async () => {
    installBtn.disabled = true;
    errorEl.classList.add("hidden");
    try {
      await apiFetch("/api/update/install", { method: "POST" });
      if (typeof showToast === "function") showToast("Installing update…");
      await load();
      schedulePolling();
    } catch (err) {
      errorEl.textContent = err.message || "Failed to start update";
      errorEl.classList.remove("hidden");
      installBtn.disabled = false;
    }
  });

  manualForm.addEventListener("submit", (e) => {
    e.preventDefault();
    const file = manualFileInput.files && manualFileInput.files[0];
    if (!file) {
      errorEl.textContent = "Select a .mup bundle file first.";
      errorEl.classList.remove("hidden");
      return;
    }

    errorEl.classList.add("hidden");
    manualBtn.disabled = true;
    manualProgressWrap.classList.remove("hidden");
    manualProgressBar.style.width = "0%";
    manualProgressLabel.textContent = "Uploading 0%";

    const xhr = new XMLHttpRequest();
    xhr.open("POST", "/api/update");
    xhr.withCredentials = true;

    xhr.upload.addEventListener("progress", (ev) => {
      if (ev.lengthComputable && ev.total > 0) {
        const pct = Math.min(100, Math.round((ev.loaded / ev.total) * 100));
        manualProgressBar.style.width = `${pct}%`;
        manualProgressLabel.textContent = `Uploading ${pct}%`;
      }
    });

    xhr.addEventListener("load", () => {
      manualBtn.disabled = false;
      if (xhr.status === 401) {
        triggerUnauthorized();
        return;
      }
      if (xhr.status >= 200 && xhr.status < 300) {
        manualProgressLabel.textContent = "Uploaded — verifying…";
        manualFileInput.value = "";
        if (typeof showToast === "function") showToast("Update bundle uploaded");
        load().catch(() => {});
        schedulePolling();
      } else {
        let msg = `Upload failed (${xhr.status})`;
        try {
          const parsed = JSON.parse(xhr.responseText);
          if (parsed && (parsed.error || parsed.message)) msg = parsed.error || parsed.message;
        } catch {
          // ignore
        }
        errorEl.textContent = msg;
        errorEl.classList.remove("hidden");
      }
    });

    xhr.addEventListener("error", () => {
      manualBtn.disabled = false;
      errorEl.textContent = "Network error uploading bundle";
      errorEl.classList.remove("hidden");
    });

    const form = new FormData();
    form.append("file", file, file.name);
    xhr.send(form);
  });

  return { load, stopPolling };
}

export function getUpdateUiState(data) {
  const state = (data && data.state) || "idle";
  let badgeClass = "";
  if (state === "committed" || state === "downloaded") badgeClass = "badge-ok";
  else if (state === "rolled_back" || state === "failed") badgeClass = "badge-danger";
  else if (ACTIVE_STATES.has(state)) badgeClass = "badge-warn";

  const showProgress =
    state === "downloading" ||
    state === "verifying" ||
    state === "installing" ||
    (typeof data?.progress_pct === "number" && data.progress_pct > 0 && data.progress_pct < 100);

  const progressPct = showProgress
    ? Math.max(0, Math.min(100, Number(data?.progress_pct) || 0))
    : 0;

  const canInstall =
    Boolean(data?.available) &&
    (state === "idle" || state === "downloaded" || state === "failed" || state === "committed");

  const busy = ACTIVE_STATES.has(state);

  return { state, badgeClass, showProgress, progressPct, canInstall, busy };
}
