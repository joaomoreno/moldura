# 003: Image Processing Pipeline

- **ID:** 003
- **Wave:** 1
- **Area:** Web (`moldura-web`)
- **Depends on:** 001
- **Blocks:** 012
- **Owned paths:**
  - `crates/moldura-web/src/processor.rs`
  - (image, EXIF, resize, and CMS dependencies are pre-declared by `001`)

---

## Goal

Build a fast, memory-bounded, photo-only image processing pipeline. It:
- validates uploaded files
- extracts EXIF orientation and capture date (timezone-correct)
- bakes in the orientation
- converts color to sRGB and flattens alpha
- shrinks images to the display's resolution
- generates `320×320` square thumbnails
- encodes baseline JPEGs

---

## Context & Interface Contracts

Uses `DisplayInfo`, `PhotoId`, `PhotoMeta`, and the filename formatting from `001`.

### Public API (`crates/moldura-web/src/processor.rs`)
- `ProcessedPhoto`: `id`, `filename`, `taken_at: DateTime<Utc>`, `width`, `height`, `photo_jpeg: Vec<u8>`, `thumb_jpeg: Vec<u8>`.
- `ProcessError`: errors with human-readable `Display` text, shown verbatim in `POST /api/photos` `errors[].reason`:
  - `UnsupportedFormat(String)`: video, GIF, SVG, PDF, text, etc.
  - `Heic`: *"HEIC/HEIF photos aren't supported. On iPhone, upload through Safari (which converts automatically) or set Settings → Camera → Formats → Most Compatible."*
  - `ImageTooLarge { megapixels }` / `DecodeFailed(String)` / `EncodeFailed(String)`
- `TimeHints { last_modified: Option<DateTime<Utc>>, client_now: Option<DateTime<Utc>>, server_time_synced: bool, timezone: chrono_tz::Tz }`
- `process_upload(source: &Path /* staged file */, id: PhotoId, target: DisplayInfo, hints: TimeHints) -> Result<ProcessedPhoto, ProcessError>`. `012` computes `id` while streaming.

---

## Requirements

1. **Strict photo-only validation (magic bytes, not file extension):**
   - Accept only **JPEG**, **PNG**, and **WebP**.
   - Detect **HEIC/HEIF** (`ftypheic`, `ftypheix`, `ftypmif1`, `ftypmsf1`) and reject it with the dedicated `Heic` message.
   - Reject videos (`mp4`/`mov` `ftyp`, `webm`/`mkv`, `avi`), GIF, PDF, SVG, and anything else.
2. **EXIF (`kamadak-exif`):**
   - Apply `Orientation` `1..=8` exactly to the pixels.
   - **Capture time:** `DateTimeOriginal` → `DateTimeDigitized` → `DateTime`. EXIF times are *naive local time*:
     - If the matching `OffsetTimeOriginal`/`OffsetTimeDigitized`/`OffsetTime` tag exists, use it.
     - Otherwise, interpret the time in the frame's configured `timezone`.
     - Then convert to UTC for the filename.
   - **Fallbacks when there is no EXIF date:** `last_modified` → `client_now` → `Utc::now()` **only if `server_time_synced`** → otherwise `client_now`. If none of these exist, use `Utc::now()` and log a warning. This prevents photos dated 1970 or to the build time when the RPi4's RTC-less clock hasn't synced yet.
3. **Memory-bounded decode (1–2 GB RPi4 models):**
   - Read the dimensions from the header **before** decoding. Reject anything over **50 MP**.
   - For JPEG sources much larger than the target, use **DCT-domain downscaled decoding** (1/2, 1/4, or 1/8 size, e.g. `jpeg-decoder`'s `scale()`) to the smallest scale that still exceeds the target. This cuts peak RAM and CPU dramatically for 48 MP phone photos.
   - Document the measured peak RSS per 12 / 24 / 48 MP input.
4. **Color management:**
   - If the source has an embedded ICC profile (for example, iPhone **Display P3**), **convert the pixels to sRGB** with a pure-Rust CMS (`moxcms` or `qcms`) before stripping metadata. Stripping the profile without converting makes photos look washed out.
   - Decode CMYK/YCCK JPEGs correctly (invert Adobe CMYK) or reject them with a clear reason. Never silently produce garbage.
5. **Alpha flattening:** composite PNG/WebP alpha over **black** (to match the letterbox bars) before JPEG encoding. 16-bit PNGs are reduced to 8-bit.
6. **Shrink-only display resize:** preserve aspect ratio so that `out_w <= target.width` and `out_h <= target.height`. **Never upscale.** Use `fast_image_resize` (NEON/SIMD) with Lanczos3 or CatmullRom.
7. **Thumbnail:** center-crop to a square and resize to `320×320` (smaller sources stay smaller and square).
8. **Baseline JPEG encoding:** photos at quality `88`, thumbs at quality `80`. Strip all EXIF/ICC/XMP metadata from the output, which also removes GPS for privacy.

---

## Implementation Notes & Pitfalls

- Missing EXIF must never fail an upload. PNG/WebP may or may not have EXIF chunks.
- Keep `process_upload` synchronous. `012` calls it in `spawn_blocking`.
- Generate all test fixtures in code: synthetic JPEGs with each orientation, P3-tagged images, alpha PNGs, CMYK JPEGs, fake HEIC/MP4 headers.

---

## Acceptance Criteria

- [ ] Rejects MP4/WebM/GIF/random bytes with `UnsupportedFormat`, and HEIC with the `Heic` message.
- [ ] Correctly rotates/flips synthetic images for all 8 EXIF orientations.
- [ ] EXIF times with an offset tag and without one (in a non-UTC timezone) convert to the correct UTC `taken_at`.
- [ ] With no EXIF and `server_time_synced = false`, `taken_at` comes from `last_modified` or `client_now`, never the server's unsynced clock.
- [ ] Never upscales and preserves aspect ratio for landscape, portrait, and square images.
- [ ] Rejects inputs over 50 MP before allocating pixels. DCT-scaled decode is used for large JPEGs.
- [ ] A P3-tagged red patch converts to the expected sRGB value. An alpha PNG is flattened onto black.
- [ ] Outputs valid baseline JPEGs with no EXIF/ICC segments.

---

## Verification

```bash
cargo test -p moldura-web processor
cargo clippy -p moldura-web --all-targets -- -D warnings
```
