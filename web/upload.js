import { triggerUnauthorized } from "./api.js";

const MAX_VISIBLE_ERRORS = 50;
const RECYCLE_WORKER_ABOVE_BYTES = 12 * 1024 * 1024;

export function defaultWorkerConcurrency(nav = typeof navigator !== "undefined" ? navigator : null) {
  const ua = (nav && nav.userAgent) || "";
  const isMobile = /Android|iPhone|iPad|iPod/i.test(ua);
  const cores = (nav && Number.isFinite(nav.hardwareConcurrency) && nav.hardwareConcurrency) || 2;
  const maxWorkers = isMobile ? 2 : 4;
  return Math.max(1, Math.min(cores, maxWorkers));
}

export function initUpload({ getDisplaySize, getTimezone, onUploadComplete, showToast }) {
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
  let wasmAvailable = typeof Worker !== "undefined" && typeof WebAssembly !== "undefined";
  let nextJobId = 1;

  // Active in-flight progress map: jobKey -> { name, pct }
  const activeJobs = new Map();
  // Idle WASM workers ready for reuse across a batch
  const idleWorkers = [];
  const allWorkers = new Set();

  function terminateAllWorkers() {
    for (const w of allWorkers) {
      try {
        w.terminate();
      } catch {
        // ignore
      }
    }
    allWorkers.clear();
    idleWorkers.length = 0;
  }

  function acquireWorker() {
    if (idleWorkers.length > 0) {
      return idleWorkers.pop();
    }
    const w = new Worker("./upload-worker.js", { type: "module" });
    allWorkers.add(w);
    return w;
  }

  function releaseWorker(worker, recycle) {
    if (!allWorkers.has(worker)) return;
    if (recycle || !wasmAvailable) {
      allWorkers.delete(worker);
      try {
        worker.terminate();
      } catch {
        // ignore
      }
      return;
    }
    idleWorkers.push(worker);
  }

  function processFileInWasm(file, targetWidth, targetHeight, timezone) {
    return new Promise((resolve, reject) => {
      let worker;
      try {
        worker = acquireWorker();
      } catch (err) {
        wasmAvailable = false;
        reject({ fatalWasm: true, message: err && err.message ? err.message : String(err) });
        return;
      }

      const jobId = nextJobId++;
      const recycleAfter = file.size > RECYCLE_WORKER_ABOVE_BYTES;

      const cleanup = () => {
        worker.removeEventListener("message", onMessage);
        worker.removeEventListener("error", onError);
      };

      const onMessage = (event) => {
        const msg = event.data;
        if (!msg || msg.jobId !== jobId) return;
        cleanup();
        if (msg.ok) {
          releaseWorker(worker, recycleAfter);
          resolve(msg);
        } else {
          if (msg.fatalWasm) {
            wasmAvailable = false;
            terminateAllWorkers();
          } else {
            releaseWorker(worker, recycleAfter);
          }
          reject({ fatalWasm: Boolean(msg.fatalWasm), message: msg.error || "Failed to process image" });
        }
      };

      const onError = (err) => {
        cleanup();
        wasmAvailable = false;
        terminateAllWorkers();
        reject({ fatalWasm: true, message: (err && err.message) || "Worker error" });
      };

      worker.addEventListener("message", onMessage);
      worker.addEventListener("error", onError);

      file
        .arrayBuffer()
        .then((buffer) => {
          worker.postMessage(
            {
              jobId,
              buffer,
              targetWidth,
              targetHeight,
              lastModifiedMs: file.lastModified || 0,
              clientNowMs: Date.now(),
              timezone,
            },
            [buffer]
          );
        })
        .catch((err) => {
          cleanup();
          releaseWorker(worker, true);
          reject({ fatalWasm: false, message: (err && err.message) || "Failed to read file" });
        });
    });
  }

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
    activeJobs.clear();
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

  function renderProgress() {
    let activeFraction = 0;
    let firstActive = null;
    for (const info of activeJobs.values()) {
      activeFraction += Math.max(0, Math.min(100, info.pct)) / 100;
      if (!firstActive) firstActive = info;
    }

    const pct = totalCount > 0
      ? Math.max(0, Math.min(100, Math.round(((completedCount + activeFraction) / totalCount) * 100)))
      : 0;
    progressFillEl.style.width = `${pct}%`;

    if (isUploading) {
      const activeIndex = Math.min(completedCount + 1, totalCount);
      progressTitleEl.textContent = `Uploading ${activeIndex} of ${totalCount} (${pct}%)`;
      if (firstActive) {
        const extra = activeJobs.size > 1 ? ` (+${activeJobs.size - 1} in parallel)` : "";
        currentFileEl.textContent = `${firstActive.name} · ${firstActive.pct}%${extra}`;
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
    renderProgress();
    if (!isUploading) {
      processQueue();
    }
  }

  async function processQueue() {
    isUploading = true;
    clearBtn.disabled = true;

    let stoppedForStorage = false;
    let unauthorized = false;

    const concurrency = wasmAvailable ? defaultWorkerConcurrency() : 1;

    const runSlot = async () => {
      while (pendingFiles.length > 0 && !unauthorized) {
        if (stoppedForStorage) {
          const remaining = pendingFiles.length;
          const first = pendingFiles[0];
          pendingFiles = [];
          if (remaining > 0) {
            errCount += remaining;
            completedCount += remaining;
            const label = remaining === 1 ? first.name : `${remaining} remaining files`;
            appendErrorRow(label, "Skipped (storage full)");
            renderProgress();
          }
          break;
        }

        const file = pendingFiles.shift();
        if (!file) break;

        const jobKey = nextJobId++;
        activeJobs.set(jobKey, { name: file.name, pct: 0 });
        renderProgress();

        const updatePct = (pct) => {
          const entry = activeJobs.get(jobKey);
          if (entry) {
            entry.pct = pct;
            renderProgress();
          }
        };

        try {
          let result;
          if (wasmAvailable) {
            const disp =
              typeof getDisplaySize === "function"
                ? getDisplaySize()
                : { width: 1920, height: 1080 };
            const tz = typeof getTimezone === "function" ? getTimezone() : "UTC";

            let processed = null;
            let fallbackToRaw = false;

            try {
              processed = await processFileInWasm(
                file,
                disp.width || 1920,
                disp.height || 1080,
                tz || "UTC"
              );
              updatePct(50);
            } catch (wasmErr) {
              if (wasmErr && wasmErr.fatalWasm) {
                fallbackToRaw = true;
              } else {
                errCount += 1;
                appendErrorRow(file.name, (wasmErr && wasmErr.message) || "Rejected");
                activeJobs.delete(jobKey);
                completedCount += 1;
                renderProgress();
                continue;
              }
            }

            if (fallbackToRaw) {
              result = await uploadRawFile(file, updatePct);
            } else {
              result = await uploadPreprocessedPhoto(file.name, processed, (uploadPct) => {
                updatePct(50 + Math.round(uploadPct / 2));
              });
            }
          } else {
            result = await uploadRawFile(file, updatePct);
          }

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
            unauthorized = true;
            pendingFiles = [];
            activeJobs.delete(jobKey);
            break;
          }
          const reason = (err && err.message) || "Upload failed";
          errCount += 1;
          appendErrorRow(file.name, reason);

          if (err && (err.status === 507 || isStorageFullReason(reason))) {
            stoppedForStorage = true;
            storageBanner.classList.remove("hidden");
          }
        }

        activeJobs.delete(jobKey);
        completedCount += 1;
        renderProgress();
      }
    };

    const workers = [];
    const slotCount = Math.max(1, Math.min(concurrency, pendingFiles.length || 1));
    for (let i = 0; i < slotCount; i += 1) {
      workers.push(runSlot());
    }
    await Promise.all(workers);

    // Release WASM workers once the batch finishes so browser memory returns to the OS.
    terminateAllWorkers();

    if (unauthorized) {
      isUploading = false;
      clearBtn.disabled = false;
      triggerUnauthorized();
      return;
    }

    isUploading = false;
    clearBtn.disabled = false;
    renderProgress();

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
      terminateAllWorkers();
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

function sendMultipart(form, onProgress) {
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

    xhr.send(form);
  });
}

function uploadPreprocessedPhoto(filename, processed, onProgress) {
  const form = new FormData();
  form.append("preprocessed", "1");
  form.append("source_id", processed.id);
  form.append("taken_at", processed.takenAt);
  form.append("filename", filename);
  form.append("client_now", new Date().toISOString());
  form.append(
    "photo",
    new Blob([processed.photoBuffer], { type: "image/jpeg" }),
    `${processed.id}.jpg`
  );
  form.append(
    "thumb",
    new Blob([processed.thumbBuffer], { type: "image/jpeg" }),
    `${processed.id}_thumb.jpg`
  );
  return sendMultipart(form, onProgress);
}

function uploadRawFile(file, onProgress) {
  const form = new FormData();
  form.append("files[]", file, file.name);
  form.append("last_modified[]", String(file.lastModified || 0));
  form.append("client_now", new Date().toISOString());
  return sendMultipart(form, onProgress);
}
