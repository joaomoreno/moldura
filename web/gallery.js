import { apiFetch } from "./api.js";

export function formatTakenAt(isoStr, tz = "UTC") {
  if (!isoStr) return "";
  const date = new Date(isoStr);
  if (Number.isNaN(date.getTime())) return isoStr;
  try {
    return new Intl.DateTimeFormat(undefined, {
      dateStyle: "medium",
      timeStyle: "short",
      timeZone: tz || "UTC",
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}

export function initGallery({ getTimezone, onPhotosChanged, showToast }) {
  const gridEl = document.getElementById("gallery-grid");
  const emptyEl = document.getElementById("gallery-empty");
  const countEl = document.getElementById("gallery-count");
  const orderSelect = document.getElementById("gallery-order");
  const selectBtn = document.getElementById("gallery-select-btn");
  const batchBar = document.getElementById("gallery-batch-bar");
  const selectedCountEl = document.getElementById("gallery-selected-count");
  const selectAllBtn = document.getElementById("gallery-select-all-btn");
  const deleteSelectedBtn = document.getElementById("gallery-delete-selected-btn");
  const cancelSelectBtn = document.getElementById("gallery-cancel-select-btn");

  const lightbox = document.getElementById("lightbox");
  const lightboxBackdrop = document.getElementById("lightbox-backdrop");
  const lightboxImg = document.getElementById("lightbox-img");
  const lightboxDate = document.getElementById("lightbox-date");
  const lightboxDims = document.getElementById("lightbox-dims");
  const lightboxPrev = document.getElementById("lightbox-prev");
  const lightboxNext = document.getElementById("lightbox-next");
  const lightboxClose = document.getElementById("lightbox-close");
  const lightboxDeleteBtn = document.getElementById("lightbox-delete-btn");
  const lightboxDeleteConfirm = document.getElementById("lightbox-delete-confirm");
  const lightboxDeleteYes = document.getElementById("lightbox-delete-yes");
  const lightboxDeleteNo = document.getElementById("lightbox-delete-no");

  let photos = [];
  let selectMode = false;
  let selectedIds = new Set();
  let activeIndex = -1;

  async function load() {
    const order = orderSelect.value === "asc" ? "asc" : "desc";
    const list = await apiFetch(`/api/photos?order=${order}`);
    photos = Array.isArray(list) ? list : [];
    const validIds = new Set(photos.map((p) => p.id));
    for (const id of Array.from(selectedIds)) {
      if (!validIds.has(id)) selectedIds.delete(id);
    }
    render();
  }

  function render() {
    countEl.textContent = photos.length > 0 ? `(${photos.length})` : "";
    emptyEl.classList.toggle("hidden", photos.length > 0);
    selectBtn.classList.toggle("hidden", photos.length === 0 || selectMode);
    batchBar.classList.toggle("hidden", !selectMode);

    if (selectMode) {
      selectedCountEl.textContent = `${selectedIds.size} selected`;
      deleteSelectedBtn.disabled = selectedIds.size === 0;
    }

    const fragment = document.createDocumentFragment();
    photos.forEach((photo, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "photo-tile";
      btn.setAttribute("role", "listitem");
      btn.setAttribute("aria-label", `Photo ${idx + 1}`);
      if (selectMode && selectedIds.has(photo.id)) {
        btn.classList.add("is-selected");
      }

      const img = document.createElement("img");
      img.src = photo.thumb_url;
      img.alt = "";
      img.loading = "lazy";
      img.decoding = "async";
      btn.appendChild(img);

      if (selectMode) {
        const badge = document.createElement("span");
        badge.className = "photo-select-badge";
        badge.textContent = selectedIds.has(photo.id) ? "✓" : "";
        btn.appendChild(badge);
      }

      btn.addEventListener("click", () => {
        if (selectMode) {
          if (selectedIds.has(photo.id)) {
            selectedIds.delete(photo.id);
          } else {
            selectedIds.add(photo.id);
          }
          render();
        } else {
          openLightbox(idx);
        }
      });

      fragment.appendChild(btn);
    });

    gridEl.replaceChildren(fragment);
  }

  function openLightbox(index) {
    if (index < 0 || index >= photos.length) return;
    activeIndex = index;
    const photo = photos[index];

    const tz = (typeof getTimezone === "function" && getTimezone()) || "UTC";
    lightboxImg.src = photo.url;
    lightboxDate.textContent = formatTakenAt(photo.taken_at, tz);
    lightboxDims.textContent = `${photo.width} × ${photo.height}`;
    lightboxPrev.disabled = index === 0;
    lightboxNext.disabled = index === photos.length - 1;
    resetDeleteConfirm();
    lightbox.classList.remove("hidden");
  }

  function closeLightbox() {
    lightbox.classList.add("hidden");
    lightboxImg.src = "";
    activeIndex = -1;
    resetDeleteConfirm();
  }

  function resetDeleteConfirm() {
    lightboxDeleteBtn.classList.remove("hidden");
    lightboxDeleteConfirm.classList.add("hidden");
    lightboxDeleteYes.disabled = false;
  }

  lightboxBackdrop.addEventListener("click", closeLightbox);
  lightboxClose.addEventListener("click", closeLightbox);

  lightboxPrev.addEventListener("click", () => {
    if (activeIndex > 0) openLightbox(activeIndex - 1);
  });

  lightboxNext.addEventListener("click", () => {
    if (activeIndex < photos.length - 1) openLightbox(activeIndex + 1);
  });

  document.addEventListener("keydown", (e) => {
    if (lightbox.classList.contains("hidden")) return;
    if (e.key === "Escape") closeLightbox();
    else if (e.key === "ArrowLeft" && activeIndex > 0) openLightbox(activeIndex - 1);
    else if (e.key === "ArrowRight" && activeIndex < photos.length - 1) openLightbox(activeIndex + 1);
  });

  lightboxDeleteBtn.addEventListener("click", () => {
    lightboxDeleteBtn.classList.add("hidden");
    lightboxDeleteConfirm.classList.remove("hidden");
  });

  lightboxDeleteNo.addEventListener("click", resetDeleteConfirm);

  lightboxDeleteYes.addEventListener("click", async () => {
    if (activeIndex < 0 || activeIndex >= photos.length) return;
    const photo = photos[activeIndex];
    lightboxDeleteYes.disabled = true;
    try {
      await apiFetch(`/api/photos/${encodeURIComponent(photo.id)}`, { method: "DELETE" });
      closeLightbox();
      await load();
      if (typeof onPhotosChanged === "function") await onPhotosChanged();
      if (typeof showToast === "function") showToast("Photo deleted");
    } catch (err) {
      lightboxDeleteYes.disabled = false;
      if (typeof showToast === "function") showToast(err.message || "Delete failed");
    }
  });

  orderSelect.addEventListener("change", () => {
    load().catch((err) => {
      if (typeof showToast === "function") showToast(err.message || "Failed to load photos");
    });
  });

  selectBtn.addEventListener("click", () => {
    selectMode = true;
    selectedIds.clear();
    render();
  });

  cancelSelectBtn.addEventListener("click", () => {
    selectMode = false;
    selectedIds.clear();
    render();
  });

  selectAllBtn.addEventListener("click", () => {
    if (selectedIds.size === photos.length) {
      selectedIds.clear();
    } else {
      for (const p of photos) selectedIds.add(p.id);
    }
    render();
  });

  deleteSelectedBtn.addEventListener("click", async () => {
    const ids = Array.from(selectedIds);
    if (ids.length === 0) return;
    deleteSelectedBtn.disabled = true;
    let deleted = 0;
    for (const id of ids) {
      try {
        await apiFetch(`/api/photos/${encodeURIComponent(id)}`, { method: "DELETE" });
        deleted += 1;
      } catch {
        // Continue deleting remaining selected items.
      }
    }
    selectMode = false;
    selectedIds.clear();
    await load();
    if (typeof onPhotosChanged === "function") await onPhotosChanged();
    if (typeof showToast === "function") {
      showToast(`Deleted ${deleted} photo${deleted === 1 ? "" : "s"}`);
    }
  });

  return { load };
}
