import { triggerUnauthorized } from "./api.js";

export function initUpload({ onUploadComplete, showToast }) {
  const dropZone = document.getElementById("drop-zone");
  const fileInput = document.getElementById("file-input");
  const queueEl = document.getElementById("upload-queue");
  const summaryEl = document.getElementById("upload-summary");
  const summaryTextEl = document.getElementById("upload-summary-text");
  const clearBtn = document.getElementById("upload-clear-btn");
  const storageBanner = document.getElementById("upload-storage-banner");

  let isUploading = false;
  let pendingFiles = [];

  function setQueueVisible(visible) {
    queueEl.classList.toggle("hidden", !visible);
    summaryEl.classList.toggle("hidden", !visible);
  }

  function clearQueue() {
    if (isUploading) return;
    queueEl.replaceChildren();
    storageBanner.classList.add("hidden");
    setQueueVisible(false);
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

  function createQueueRow(file) {
    const li = document.createElement("li");
    li.className = "upload-item";

    const row = document.createElement("div");
    row.className = "upload-item-row";

    const nameSpan = document.createElement("span");
    nameSpan.className = "upload-filename";
    nameSpan.textContent = file.name;

    const statusSpan = document.createElement("span");
    statusSpan.className = "upload-status";
    statusSpan.textContent = "Queued";

    row.append(nameSpan, statusSpan);

    const track = document.createElement("div");
    track.className = "progress-track";
    const fill = document.createElement("div");
    fill.className = "progress-fill";
    track.appendChild(fill);

    li.append(row, track);
    queueEl.appendChild(li);

    return { li, statusSpan, fill };
  }

  function enqueueFiles(files) {
    storageBanner.classList.add("hidden");
    setQueueVisible(true);
    for (const file of files) {
      const ui = createQueueRow(file);
      pendingFiles.push({ file, ui });
    }
    if (!isUploading) {
      processQueue();
    }
  }

  async function processQueue() {
    isUploading = true;
    clearBtn.disabled = true;

    let uploadedCount = 0;
    let dupCount = 0;
    let errCount = 0;
    let stoppedForStorage = false;

    while (pendingFiles.length > 0) {
      const item = pendingFiles.shift();
      const { file, ui } = item;

      if (stoppedForStorage) {
        ui.statusSpan.textContent = "Skipped (storage full)";
        ui.statusSpan.classList.add("upload-status-err");
        errCount += 1;
        continue;
      }

      ui.statusSpan.textContent = "Uploading 0%";

      try {
        const result = await uploadSingleFile(file, (pct) => {
          ui.fill.style.width = `${pct}%`;
          ui.statusSpan.textContent = `Uploading ${pct}%`;
        });

        ui.fill.style.width = "100%";

        if (result.uploaded && result.uploaded.length > 0) {
          const entry = result.uploaded[0];
          if (entry.duplicate) {
            ui.statusSpan.textContent = "Duplicate (already on frame)";
            ui.statusSpan.classList.add("upload-status-dup");
            dupCount += 1;
          } else {
            ui.statusSpan.textContent = "Uploaded";
            ui.statusSpan.classList.add("upload-status-ok");
            uploadedCount += 1;
          }
        } else if (result.errors && result.errors.length > 0) {
          const reason = result.errors[0].reason || "Rejected";
          ui.statusSpan.textContent = reason;
          ui.statusSpan.classList.add("upload-status-err");
          errCount += 1;

          if (isStorageFullReason(reason)) {
            stoppedForStorage = true;
            storageBanner.classList.remove("hidden");
          }
        } else {
          ui.statusSpan.textContent = "Rejected";
          ui.statusSpan.classList.add("upload-status-err");
          errCount += 1;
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
        ui.statusSpan.textContent = reason;
        ui.statusSpan.classList.add("upload-status-err");
        errCount += 1;

        if (err && (err.status === 507 || isStorageFullReason(reason))) {
          stoppedForStorage = true;
          storageBanner.classList.remove("hidden");
        }
      }

      updateSummary(uploadedCount, dupCount, errCount);
    }

    isUploading = false;
    clearBtn.disabled = false;
    updateSummary(uploadedCount, dupCount, errCount);

    if (uploadedCount > 0 && typeof onUploadComplete === "function") {
      await onUploadComplete();
    }
    if (uploadedCount > 0 && typeof showToast === "function") {
      showToast(`Uploaded ${uploadedCount} photo${uploadedCount === 1 ? "" : "s"}`);
    }
  }

  function updateSummary(uploaded, dup, err) {
    summaryTextEl.textContent = formatUploadSummary(uploaded, dup, err);
  }

  return {
    reset: () => {
      pendingFiles = [];
      isUploading = false;
      clearQueue();
    },
  };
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
