# 003: Image Processing Pipeline

- **ID:** 003
- **Wave:** 1
- **Area:** Web (`moldura-web`)
- **Depends on:** 001
- **Blocks:** 012
- **Owned paths:**
  - `crates/moldura-web/src/processor.rs`
  - `crates/moldura-web/Cargo.toml` (add image/EXIF/resize dependencies)

---

## Goal

Build a fast, memory-bounded, photo-only image processing pipeline that validates uploaded files, extracts EXIF orientation and capture date, bakes in orientation, shrinks images to the display's resolution, generates `320×320` square thumbnails, and encodes baseline JPEGs.

---

## Context & Interface Contracts

Uses `DisplayInfo`, `PhotoId`, `PhotoMeta`, and filename formatting from `001`.

### Public API (`crates/moldura-web/src/processor.rs`)
- `ProcessedPhoto`:
  - `id: PhotoId`
  - `filename: String` (`<YYYYMMDDTHHMMSSZ>_<id>.jpg`)
  - `taken_at: DateTime<Utc>`
  - `width: u32`
  - `height: u32`
  - `photo_jpeg: Vec<u8>`
  - `thumb_jpeg: Vec<u8>`
- `ProcessError` enum (human-readable reasons for `POST /api/photos` error reporting):
  - `UnsupportedFormat(String)` (e.g. video, GIF, SVG, text)
  - `ImageTooLarge` / `DecodeFailed(String)`
  - `EncodeFailed(String)`
- `process_upload(bytes: &[u8], target: DisplayInfo, fallback_taken_at: Option<DateTime<Utc>>) -> Result<ProcessedPhoto, ProcessError>`

---

## Requirements

1. **Strict photo-only validation (magic bytes, not file extension):**
   - Accept only **JPEG**, **PNG**, and **WebP**.
   - Explicitly reject videos (`mp4`/`mov` `ftyp`, `webm`/`mkv`, `avi`), animated/static `GIF`, `PDF`, `SVG`, or arbitrary binary files.
2. **EXIF parsing (`kamadak-exif`):**
   - Read EXIF `Orientation` tag (values `1..=8`) and apply the exact rotation/flip transformation to pixels so no EXIF orientation tag is needed in the output JPEG.
   - Read `DateTimeOriginal`, falling back to `DateTimeDigitized`, then `DateTime`, then `fallback_taken_at` (e.g. browser `lastModified`), then `Utc::now()`.
3. **Shrink-only display resize:**
   - Compute target `(out_w, out_h)` preserving aspect ratio such that `out_w <= target.width` and `out_h <= target.height`.
   - **Never upscale** images smaller than `target`.
   - Use `fast_image_resize` (SIMD-accelerated on `aarch64` NEON and `x86_64`) with Lanczos3 or CatmullRom filter.
4. **Thumbnail generation:**
   - Center-crop to square and resize to `320×320` (or smaller if source is smaller, or `320×320` standard). Document choice; `320×320` baseline JPEG is ideal for the gallery grid.
5. **Baseline JPEG encoding:**
   - Display photo: baseline JPEG, quality `88`.
   - Thumbnail: baseline JPEG, quality `80`.
   - Strip bloated metadata/ICC/EXIF blobs from output to keep files small and decoding fast on RPi4.
6. **Memory safety:**
   - Reject absurd pixel dimensions before full allocation (e.g. > 100 MP) to protect RPi4 RAM.

---

## Implementation Notes & Pitfalls

- `kamadak-exif` reads from `&[u8]` wrapped in `std::io::Cursor`. Be careful: PNG and WebP may or may not have EXIF chunks; missing EXIF must never fail the upload.
- Test all 8 EXIF orientation values (`1`..`8`) so rotated phone photos never appear sideways or upside down.
- Use `tokio::task::spawn_blocking` when calling `process_upload` from `moldura-web` (in `012`), keeping `process_upload` itself synchronous and easy to unit-test.

---

## Acceptance Criteria

- [ ] Rejects MP4/WebM/GIF/random bytes with `ProcessError::UnsupportedFormat`.
- [ ] Correctly rotates/flips synthetic test images for all 8 EXIF orientations.
- [ ] Never upscales an image smaller than `DisplayInfo`.
- [ ] Preserves aspect ratio when shrinking landscape, portrait, and square images to fit `DisplayInfo`.
- [ ] Outputs valid baseline JPEGs for both `photo_jpeg` and `thumb_jpeg`.

---

## Verification

```bash
cargo test -p moldura-web processor
cargo clippy -p moldura-web --all-targets -- -D warnings
```
