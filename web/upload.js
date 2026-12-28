import { triggerUnauthorized } from "./api.js";

const MAX_VISIBLE_ERRORS = 50;

export function initUpload({ onUploadComplete, showToast }) {
  const dropZone = document.getElementById("drop-zone");
  const fileInput = document.getElementById("file-input");
  const panelEl = document.getElementById("upload-panel");
  const queueEl = document.getElementById("upload-queue");
  const summaryEl = document.getElementById("upload-summary");
  const progressTitleEl = document.getElementById("upload-progress-title");
  const summaryTextEl = document.getElementById("upload-summary-text");
  const progressFillEl = document.getElementById("upload-progress-fill");
  const currentFileEl = document.getElementById("upload-current-file");
  const clearBtn = document.getElementById("upload-clear-btn");
  const storageBanner = document.getElementById("upload-storage-banner");

  let isUploading = false;
  let pendingFiles = [];
  let totalCount = 0;
  let completedCount = 0;
  let uploadedCount = 0;
  let dupCount = 0;
  let errCount = 0;
  let visibleErrorRows = 0;
  let hiddenErrorCount = 0;
  let overflowRowEl = null;

  function setPanelVisible(visible) {
    panelEl.classList.toggle("hidden", !visible);
    summaryEl.classList.toggle("hidden", !visible);
  }

  function resetStats() {
    totalCount = 0;
    completedCount = 0;
    uploadedCount = 0;
    dupCount = 0;
    errCount = 0;
    visibleErrorRows = 0;
    hiddenErrorCount = 0;
    overflowRowEl = null;
    queueEl.replaceChildren();
    queueEl.classList.add("hidden");
    progressFillEl.style.width = "0%";
    currentFileEl.textContent = "";
    currentFileEl.classList.add("hidden");
    progressTitleEl.textContent = "";
    summaryTextEl.textContent = "";
  }

  function clearQueue() {
    if (isUploading) return;
    resetStats();
    storageBanner.classList.add("hidden");
    setPanelVisible(false);
  }

  clearBtn.addEventListener("click", clearQueue);

  fileInput.addEventListener("change", () => {
    if (fileInput.files && fileInput.files.length > 0) {
      enqueueFiles(Array.from(fileInput.files));
      fileInput.value = "";
    }
  });

  dropZone.addEventListener("dragover", (e) => {
    e.preventDefault();
    dropZone.classList.add("is-dragover");
  });

  dropZone.addEventListener("dragleave", (e) => {
    if (!dropZone.contains(e.relatedTarget)) {
      dropZone.classList.remove("is-dragover");
    }
  });

  dropZone.addEventListener("drop", (e) => {
    e.preventDefault();
    dropZone.classList.remove("is-dragover");
    if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      enqueueFiles(Array.from(e.dataTransfer.files));
    }
  });

  function appendErrorRow(filename, reason) {
    queueEl.classList.remove("hidden");

    if (visibleErrorRows >= MAX_VISIBLE_ERRORS) {
      hiddenErrorCount += 1;
      if (!overflowRowEl) {
        overflowRowEl = document.createElement("li");
        overflowRowEl.className = "upload-item";
        const row = document.createElement("div");
        row.className = "upload-item-row";
        const span = document.createElement("span");
        span.className = "upload-status upload-status-err";
        row.appendChild(span);
        overflowRowEl.appendChild(row);
        queueEl.appendChild(overflowRowEl);
      }
      const span = overflowRowEl.querySelector(".upload-status");
      if (span) {
        span.textContent = `+ ${hiddenErrorCount} more failed`;
      }
      return;
    }

    const li = document.createElement("li");
    li.className = "upload-item";

    const row = document.createElement("div");
    row.className = "upload-item-row";

    const nameSpan = document.createElement("span");
    nameSpan.className = "upload-filename";
    nameSpan.textContent = filename;

    const statusSpan = document.createElement("span");
    statusSpan.className = "upload-status upload-status-err";
    statusSpan.textContent = reason;

    row.append(nameSpan, statusSpan);
    li.appendChild(row);
    queueEl.appendChild(li);
    visibleErrorRows += 1;
  }

  function renderProgress(currentFileName, currentFilePct) {
    const pct = computeOverallPercent(completedCount, totalCount, currentFilePct);
    progressFillEl.style.width = `${pct}%`;

    if (isUploading) {
      const activeIndex = Math.min(completedCount + 1, totalCount);
      progressTitleEl.textContent = `Uploading ${activeIndex} of ${totalCount} (${pct}%)`;
      if (currentFileName) {
        currentFileEl.textContent = `${currentFileName} · ${currentFilePct}%`;
        currentFileEl.classList.remove("hidden");
      } else {
        currentFileEl.classList.add("hidden");
      }
    } else {
      const label = totalCount === 1 ? "1 file" : `${totalCount} files`;
      progressTitleEl.textContent = `Upload complete · ${label}`;
      currentFileEl.textContent = "";
      currentFileEl.classList.add("hidden");
    }

    summaryTextEl.textContent = formatUploadSummary(uploadedCount, dupCount, errCount);
  }

  function enqueueFiles(files) {
    if (!isUploading) {
      resetStats();
      storageBanner.classList.add("hidden");
    }
    setPanelVisible(true);
    totalCount += files.length;
    pendingFiles.push(...files);
    renderProgress(null, 0);
    if (!isUploading) {
      processQueue();
    }
  }

  async function processQueue() {
    isUploading = true;
    clearBtn.disabled = true;

    let stoppedForStorage = false;

    while (pendingFiles.length > 0) {
      const file = pendingFiles.shift();

      if (stoppedForStorage) {
        const remaining = 1 + pendingFiles.length;
        pendingFiles = [];
        errCount += remaining;
        completedCount += remaining;
        const label =
          remaining === 1 ? file.name : `${remaining} remaining files`;
        appendErrorRow(label, "Skipped (storage full)");
        renderProgress(null, 0);
        break;
      }

      renderProgress(file.name, 0);

      try {
        const result = await uploadSingleFile(file, (pct) => {
          renderProgress(file.name, pct);
        });

        if (result.uploaded && result.uploaded.length > 0) {
          const entry = result.uploaded[0];
          if (entry.duplicate) {
            dupCount += 1;
          } else {
            uploadedCount += 1;
          }
        } else if (result.errors && result.errors.length > 0) {
          const reason = result.errors[0].reason || "Rejected";
          errCount += 1;
          appendErrorRow(file.name, reason);

          if (isStorageFullReason(reason)) {
            stoppedForStorage = true;
            storageBanner.classList.remove("hidden");
          }
        } else {
          errCount += 1;
          appendErrorRow(file.name, "Rejected");
        }
      } catch (err) {
        if (err && err.status === 401) {
          pendingFiles = [];
          isUploading = false;
          clearBtn.disabled = false;
          triggerUnauthorized();
          return;
        }
        const reason = (err && err.message) || "Upload failed";
        errCount += 1;
        appendErrorRow(file.name, reason);

        if (err && (err.status === 507 || isStorageFullReason(reason))) {
          stoppedForStorage = true;
          storageBanner.classList.remove("hidden");
        }
      }

      completedCount += 1;
      renderProgress(null, 0);
    }

    isUploading = false;
    clearBtn.disabled = false;
    renderProgress(null, 100);

    if (uploadedCount > 0 && typeof onUploadComplete === "function") {
      await onUploadComplete();
    }
    if (uploadedCount > 0 && typeof showToast === "function") {
      showToast(`Uploaded ${uploadedCount} photo${uploadedCount === 1 ? "" : "s"}`);
    }
  }

  return {
    reset: () => {
      pendingFiles = [];
      isUploading = false;
      clearQueue();
    },
  };
}

export function computeOverallPercent(completed, total, currentFilePct = 0) {
  if (!total || total <= 0) return 0;
  const clampedFile = Math.max(0, Math.min(100, currentFilePct));
  const raw = ((completed + clampedFile / 100) / total) * 100;
  return Math.max(0, Math.min(100, Math.round(raw)));
}

export function formatUploadSummary(uploaded, dup, err) {
  const parts = [];
  if (uploaded > 0) parts.push(`${uploaded} uploaded`);
  if (dup > 0) parts.push(`${dup} duplicate`);
  if (err > 0) parts.push(`${err} failed`);
  return parts.length > 0 ? parts.join(" · ") : "Uploading…";
}

export function isStorageFullReason(reason) {
  return typeof reason === "string" && reason.toLowerCase().includes("storage full");
}

function uploadSingleFile(file, onProgress) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", "/api/photos");
    xhr.withCredentials = true;

    xhr.upload.addEventListener("progress", (e) => {
      if (e.lengthComputable && e.total > 0) {
        const pct = Math.min(100, Math.round((e.loaded / e.total) * 100));
        onProgress(pct);
      }
    });

    xhr.addEventListener("load", () => {
      let data = null;
      try {
        data = xhr.responseText ? JSON.parse(xhr.responseText) : null;
      } catch {
        data = null;
      }

      if (xhr.status === 401) {
        reject({ status: 401, message: "Authentication required" });
        return;
      }

      if (xhr.status >= 200 && xhr.status < 300 && data) {
        resolve(data);
        return;
      }

      const msg = (data && (data.error || data.message)) || `HTTP ${xhr.status}`;
      reject({ status: xhr.status, message: msg, data });
    });

    xhr.addEventListener("error", () => {
      reject({ status: 0, message: "Network error" });
    });

    xhr.addEventListener("abort", () => {
      reject({ status: 0, message: "Upload cancelled" });
    });

    const form = new FormData();
    form.append("files[]", file, file.name);
    form.append("last_modified[]", String(file.lastModified || 0));
    form.append("client_now", new Date().toISOString());

    xhr.send(form);
  });
}
