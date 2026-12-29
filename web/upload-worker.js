import init, { process_photo } from "./wasm/moldura_wasm.js";

let initPromise = null;

function ensureWasmReady() {
  if (!initPromise) {
    initPromise = init().catch((err) => {
      initPromise = null;
      throw err;
    });
  }
  return initPromise;
}

self.onmessage = async (event) => {
  const {
    jobId,
    buffer,
    targetWidth,
    targetHeight,
    lastModifiedMs,
    clientNowMs,
    timezone,
  } = event.data;

  try {
    await ensureWasmReady();
  } catch (err) {
    self.postMessage({
      jobId,
      ok: false,
      fatalWasm: true,
      error: err && err.message ? err.message : String(err),
    });
    return;
  }

  let processed = null;
  try {
    processed = process_photo(
      new Uint8Array(buffer),
      targetWidth,
      targetHeight,
      typeof lastModifiedMs === "number" && lastModifiedMs > 0 ? lastModifiedMs : undefined,
      typeof clientNowMs === "number" && clientNowMs > 0 ? clientNowMs : undefined,
      timezone || "UTC"
    );

    const id = processed.id;
    const takenAt = processed.taken_at;
    const width = processed.width;
    const height = processed.height;
    const photoBytes = processed.take_photo_jpeg();
    const thumbBytes = processed.take_thumb_jpeg();

    const photoBuffer = photoBytes.buffer.slice(
      photoBytes.byteOffset,
      photoBytes.byteOffset + photoBytes.byteLength
    );
    const thumbBuffer = thumbBytes.buffer.slice(
      thumbBytes.byteOffset,
      thumbBytes.byteOffset + thumbBytes.byteLength
    );

    self.postMessage(
      {
        jobId,
        ok: true,
        id,
        takenAt,
        width,
        height,
        photoBuffer,
        thumbBuffer,
      },
      [photoBuffer, thumbBuffer]
    );
  } catch (err) {
    self.postMessage({
      jobId,
      ok: false,
      fatalWasm: false,
      error: err && err.message ? err.message : String(err),
    });
  } finally {
    if (processed && typeof processed.free === "function") {
      processed.free();
    }
  }
};
