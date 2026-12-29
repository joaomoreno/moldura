use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use chrono::{DateTime, FixedOffset, LocalResult, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use fast_image_resize::images::{Image as FirImage, ImageRef as FirImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage, RgbaImage};
use jpeg_decoder::PixelFormat as JpegPixelFormat;
use moxcms::{ColorProfile, Layout, TransformOptions};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::warn;

pub const MAX_PIXELS: u64 = 50_000_000;
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const THUMB_SIZE: u32 = 320;
pub const PHOTO_JPEG_QUALITY: u8 = 88;
pub const THUMB_JPEG_QUALITY: u8 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetSize {
    pub width: u32,
    pub height: u32,
}

impl Default for TargetSize {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessedImage {
    pub id: String,
    pub filename: String,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub photo_jpeg: Vec<u8>,
    pub thumb_jpeg: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),

    #[error("image too large ({megapixels:.1} MP, max 50 MP)")]
    ImageTooLarge { megapixels: f32 },

    #[error("failed to decode image: {0}")]
    DecodeFailed(String),

    #[error("failed to encode image: {0}")]
    EncodeFailed(String),
}

#[derive(Debug, Clone, Copy)]
pub struct TimeHints {
    pub last_modified: Option<DateTime<Utc>>,
    pub client_now: Option<DateTime<Utc>>,
    pub server_time_synced: bool,
    pub timezone: Tz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputFormat {
    Jpeg,
    Png,
    WebP,
    Heic,
}

#[derive(Debug, Clone, Copy)]
struct ExifMetadata {
    orientation: u16,
    taken_at: Option<DateTime<Utc>>,
}

/// Computes the 12-character lowercase hex photo ID from raw file bytes (first 6 bytes of SHA-256).
pub fn content_photo_id(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Formats the canonical photo/thumb filename: `<YYYYMMDDTHHMMSSZ>_<id>.jpg`.
pub fn format_photo_filename(taken_at: DateTime<Utc>, id: &str) -> String {
    format!("{}_{}.jpg", taken_at.format("%Y%m%dT%H%M%SZ"), id)
}

/// Validates a pre-processed baseline JPEG (header-only, no pixel decode) and returns `(width, height)`.
pub fn validate_preprocessed_jpeg(
    bytes: &[u8],
    max_bytes: usize,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32), ProcessError> {
    if bytes.is_empty() {
        return Err(ProcessError::DecodeFailed("empty JPEG".to_owned()));
    }
    if bytes.len() > max_bytes {
        return Err(ProcessError::DecodeFailed(format!(
            "pre-processed JPEG too large ({} bytes, max {max_bytes})",
            bytes.len()
        )));
    }
    if bytes.len() < 3 || bytes[..3] != [0xFF, 0xD8, 0xFF] {
        return Err(ProcessError::UnsupportedFormat(
            "expected JPEG payload".to_owned(),
        ));
    }

    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder
        .read_info()
        .map_err(|e| ProcessError::DecodeFailed(format!("invalid JPEG header: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| ProcessError::DecodeFailed("missing JPEG info".to_owned()))?;

    let w = info.width as u32;
    let h = info.height as u32;
    check_dimensions(w, h)?;

    if w > max_width || h > max_height {
        return Err(ProcessError::DecodeFailed(format!(
            "JPEG dimensions {w}x{h} exceed maximum {max_width}x{max_height}"
        )));
    }

    Ok((w, h))
}

/// Validates, decodes, color-manages, orients, resizes, and encodes raw uploaded
/// photo bytes into a display-sized baseline JPEG and a 320x320 square thumbnail.
pub fn process_bytes(
    bytes: &[u8],
    target: TargetSize,
    hints: TimeHints,
) -> Result<ProcessedImage, ProcessError> {
    let len = bytes.len() as u64;
    if len == 0 {
        return Err(ProcessError::DecodeFailed("empty file".to_owned()));
    }
    if len > MAX_FILE_BYTES {
        return Err(ProcessError::DecodeFailed(format!(
            "file too large ({len} bytes, max {MAX_FILE_BYTES})"
        )));
    }

    let id = content_photo_id(bytes);
    let mut cursor = Cursor::new(bytes);
    process_reader(&mut cursor, id, target, hints)
}

/// File-based wrapper around the shared image processing pipeline.
pub fn process_file(
    source: &Path,
    id: String,
    target: TargetSize,
    hints: TimeHints,
) -> Result<ProcessedImage, ProcessError> {
    let file_meta = std::fs::metadata(source)
        .map_err(|e| ProcessError::DecodeFailed(format!("cannot stat upload: {e}")))?;
    if file_meta.len() == 0 {
        return Err(ProcessError::DecodeFailed("empty file".to_owned()));
    }
    if file_meta.len() > MAX_FILE_BYTES {
        return Err(ProcessError::DecodeFailed(format!(
            "file too large ({} bytes, max {MAX_FILE_BYTES})",
            file_meta.len()
        )));
    }

    let file = File::open(source)
        .map_err(|e| ProcessError::DecodeFailed(format!("cannot open upload: {e}")))?;
    let mut reader = BufReader::new(file);
    process_reader(&mut reader, id, target, hints)
}

fn process_reader<R: Read + Seek>(
    reader: &mut R,
    id: String,
    target: TargetSize,
    hints: TimeHints,
) -> Result<ProcessedImage, ProcessError> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| ProcessError::DecodeFailed(format!("seek failed: {e}")))?;
    let mut header = [0u8; 4096];
    let n = read_prefix(reader, &mut header)
        .map_err(|e| ProcessError::DecodeFailed(format!("cannot read header: {e}")))?;
    let format = detect_format(&header[..n])?;

    let exif_meta = extract_exif(reader, format, hints.timezone);
    let taken_at = resolve_taken_at(exif_meta.taken_at, hints);

    let decoded = decode_image(reader, format, exif_meta.orientation, target)?;
    let oriented = apply_orientation(decoded, exif_meta.orientation);

    let display_img = resize_display(&oriented, target)?;
    let thumb_img = resize_thumbnail(&oriented)?;

    let width = display_img.width();
    let height = display_img.height();

    let photo_jpeg = encode_jpeg(&display_img, PHOTO_JPEG_QUALITY)?;
    let thumb_jpeg = encode_jpeg(&thumb_img, THUMB_JPEG_QUALITY)?;
    let filename = format_photo_filename(taken_at, &id);

    Ok(ProcessedImage {
        id,
        filename,
        taken_at,
        width,
        height,
        photo_jpeg,
        thumb_jpeg,
    })
}

fn read_prefix<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn detect_format(header: &[u8]) -> Result<InputFormat, ProcessError> {
    if header.len() >= 3 && header[..3] == [0xFF, 0xD8, 0xFF] {
        return Ok(InputFormat::Jpeg);
    }
    if header.len() >= 8 && header[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Ok(InputFormat::Png);
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return Ok(InputFormat::WebP);
    }

    // ISO Base Media File Format (`ftyp` box at offset 4)
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        let major = &header[8..12];
        if major == b"avif" || major == b"avis" {
            return Err(ProcessError::UnsupportedFormat(
                "AVIF is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted"
                    .to_owned(),
            ));
        }
        if is_hevc_heic_brand(major) {
            return Ok(InputFormat::Heic);
        }
        // Check compatible brands (starting at offset 16, 4 bytes each)
        let box_end = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let scan_end = if box_end == 0 {
            header.len()
        } else {
            box_end.min(header.len())
        };
        let mut has_hevc_compat = false;
        let mut has_heic_compat = false;
        let mut has_avif_compat = false;
        if scan_end >= 20 {
            for chunk in header[16..scan_end].chunks_exact(4) {
                if is_hevc_heic_brand(chunk) {
                    has_hevc_compat = true;
                    has_heic_compat = true;
                } else if is_heic_brand(chunk) {
                    has_heic_compat = true;
                }
                if chunk == b"avif" || chunk == b"avis" {
                    has_avif_compat = true;
                }
            }
        }
        if major == b"mif1" || major == b"msf1" {
            if has_avif_compat && !has_hevc_compat {
                return Err(ProcessError::UnsupportedFormat(
                    "AVIF is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted"
                        .to_owned(),
                ));
            }
            return Ok(InputFormat::Heic);
        }
        if has_heic_compat && !has_avif_compat {
            return Ok(InputFormat::Heic);
        }
        return Err(ProcessError::UnsupportedFormat(
            "video (MP4/MOV) is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted"
                .to_owned(),
        ));
    }

    if header.len() >= 4 && header[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return Err(ProcessError::UnsupportedFormat(
            "video (WebM/MKV) is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted"
                .to_owned(),
        ));
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"AVI " {
        return Err(ProcessError::UnsupportedFormat(
            "video (AVI) is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted"
                .to_owned(),
        ));
    }
    if header.len() >= 6 && (&header[..6] == b"GIF87a" || &header[..6] == b"GIF89a") {
        return Err(ProcessError::UnsupportedFormat(
            "GIF is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
        ));
    }
    if header.len() >= 5 && &header[..5] == b"%PDF-" {
        return Err(ProcessError::UnsupportedFormat(
            "PDF is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
        ));
    }
    if is_svg_header(header) {
        return Err(ProcessError::UnsupportedFormat(
            "SVG is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
        ));
    }
    if header.len() >= 2 && &header[..2] == b"BM" {
        return Err(ProcessError::UnsupportedFormat(
            "BMP is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
        ));
    }
    if header.len() >= 4 && (&header[..4] == b"II*\0" || &header[..4] == b"MM\0*") {
        return Err(ProcessError::UnsupportedFormat(
            "TIFF is not supported; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
        ));
    }

    Err(ProcessError::UnsupportedFormat(
        "unrecognized file format; only JPEG, PNG, WebP, and HEIC photos are accepted".to_owned(),
    ))
}

fn is_hevc_heic_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs"
    )
}

fn is_heic_brand(brand: &[u8]) -> bool {
    is_hevc_heic_brand(brand) || matches!(brand, b"mif1" | b"msf1")
}

fn is_svg_header(header: &[u8]) -> bool {
    let trimmed = header.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(header);
    let Ok(text) = std::str::from_utf8(trimmed) else {
        let valid_len = match std::str::from_utf8(trimmed) {
            Ok(_) => trimmed.len(),
            Err(e) => e.valid_up_to(),
        };
        let prefix = std::str::from_utf8(&trimmed[..valid_len]).unwrap_or("");
        return prefix_looks_like_svg(prefix);
    };
    prefix_looks_like_svg(text)
}

fn prefix_looks_like_svg(text: &str) -> bool {
    let s = text.trim_start();
    let lower = s.to_ascii_lowercase();
    lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg"))
}

fn extract_exif<R: Read + Seek>(reader: &mut R, format: InputFormat, timezone: Tz) -> ExifMetadata {
    if reader.seek(SeekFrom::Start(0)).is_err() {
        return ExifMetadata {
            orientation: 1,
            taken_at: None,
        };
    }

    if format == InputFormat::Heic {
        // HEIF/HEIC container transforms (`irot`, `imir`, `clap`) are applied by the decoder,
        // so EXIF Orientation must not be applied a second time.
        let taken_at = heifer::read_metadata_reader(reader)
            .ok()
            .and_then(|meta| meta.exif)
            .and_then(|raw| exif::Reader::new().read_raw(raw).ok())
            .and_then(|exif_data| extract_taken_at(&exif_data, timezone));
        return ExifMetadata {
            orientation: 1,
            taken_at,
        };
    }

    let mut buf_reader = BufReader::new(reader);
    let Ok(exif_data) = exif::Reader::new().read_from_container(&mut buf_reader) else {
        return ExifMetadata {
            orientation: 1,
            taken_at: None,
        };
    };

    let orientation = exif_data
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|&v| (1..=8).contains(&v))
        .map(|v| v as u16)
        .unwrap_or(1);

    let taken_at = extract_taken_at(&exif_data, timezone);

    ExifMetadata {
        orientation,
        taken_at,
    }
}

fn extract_taken_at(exif_data: &exif::Exif, timezone: Tz) -> Option<DateTime<Utc>> {
    let tag_pairs = [
        (exif::Tag::DateTimeOriginal, exif::Tag::OffsetTimeOriginal),
        (exif::Tag::DateTimeDigitized, exif::Tag::OffsetTimeDigitized),
        (exif::Tag::DateTime, exif::Tag::OffsetTime),
    ];

    for (dt_tag, offset_tag) in tag_pairs {
        if let Some(dt_str) = get_exif_ascii(exif_data, dt_tag) {
            let offset_str = get_exif_ascii(exif_data, offset_tag);
            if let Some(parsed) = parse_exif_datetime(&dt_str, offset_str.as_deref(), timezone) {
                return Some(parsed);
            }
        }
    }
    None
}

fn get_exif_ascii(exif_data: &exif::Exif, tag: exif::Tag) -> Option<String> {
    let field = exif_data.get_field(tag, exif::In::PRIMARY)?;
    match &field.value {
        exif::Value::Ascii(vecs) => vecs
            .first()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(|s| {
                s.trim_matches(|c: char| c == '\0' || c.is_whitespace())
                    .to_owned()
            }),
        _ => Some(field.display_value().to_string()),
    }
}

fn parse_exif_datetime(
    dt_str: &str,
    offset_str: Option<&str>,
    timezone: Tz,
) -> Option<DateTime<Utc>> {
    let clean = dt_str.trim();
    if clean.is_empty() || clean.starts_with("0000") {
        return None;
    }
    let naive = NaiveDateTime::parse_from_str(clean, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(clean, "%Y-%m-%d %H:%M:%S"))
        .ok()?;

    if let Some(offset) = offset_str.and_then(parse_exif_offset) {
        return offset
            .from_local_datetime(&naive)
            .single()
            .map(|dt| dt.with_timezone(&Utc));
    }

    match timezone.from_local_datetime(&naive) {
        LocalResult::Single(dt) | LocalResult::Ambiguous(dt, _) => Some(dt.with_timezone(&Utc)),
        LocalResult::None => {
            let shifted = naive + chrono::Duration::hours(1);
            timezone
                .from_local_datetime(&shifted)
                .earliest()
                .map(|dt| dt.with_timezone(&Utc))
                .or_else(|| Some(naive.and_utc()))
        }
    }
}

fn parse_exif_offset(s: &str) -> Option<FixedOffset> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("z") {
        return FixedOffset::east_opt(0);
    }
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1i32, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1i32, r)
    } else {
        return None;
    };
    let (hh, mm) = if let Some((h, m)) = rest.split_once(':') {
        (h.trim().parse::<i32>().ok()?, m.trim().parse::<i32>().ok()?)
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        (
            rest[..2].parse::<i32>().ok()?,
            rest[2..4].parse::<i32>().ok()?,
        )
    } else {
        return None;
    };
    if hh > 23 || mm > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (hh * 3600 + mm * 60))
}

fn fallback_now() -> DateTime<Utc> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Utc::now()
    }
    #[cfg(target_arch = "wasm32")]
    {
        DateTime::UNIX_EPOCH
    }
}

fn resolve_taken_at(exif_time: Option<DateTime<Utc>>, hints: TimeHints) -> DateTime<Utc> {
    if let Some(dt) = exif_time {
        return dt;
    }
    if let Some(dt) = hints.last_modified {
        return dt;
    }
    if let Some(dt) = hints.client_now {
        return dt;
    }
    if hints.server_time_synced {
        return fallback_now();
    }
    warn!("no EXIF date, last_modified, or client_now available and server clock is unsynced; falling back to current time");
    fallback_now()
}

fn check_dimensions(width: u32, height: u32) -> Result<(), ProcessError> {
    if width == 0 || height == 0 {
        return Err(ProcessError::DecodeFailed(
            "image has zero width or height".to_owned(),
        ));
    }
    let pixels = (width as u64) * (height as u64);
    if pixels > MAX_PIXELS {
        return Err(ProcessError::ImageTooLarge {
            megapixels: pixels as f32 / 1_000_000.0,
        });
    }
    Ok(())
}

fn decode_image<R: Read + Seek>(
    reader: &mut R,
    format: InputFormat,
    orientation: u16,
    target: TargetSize,
) -> Result<RgbImage, ProcessError> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| ProcessError::DecodeFailed(format!("seek failed: {e}")))?;

    match format {
        InputFormat::Jpeg => decode_jpeg(reader, orientation, target),
        InputFormat::Png => decode_png_or_webp(reader, ImageFormat::Png),
        InputFormat::WebP => decode_png_or_webp(reader, ImageFormat::WebP),
        InputFormat::Heic => decode_heic(reader),
    }
}

fn decode_heic<R: Read + Seek>(reader: &mut R) -> Result<RgbImage, ProcessError> {
    let info = heifer::read_info_reader(&mut *reader).map_err(|e| match e {
        heifer::ReadError::Heif(heifer::Error::Unsupported(msg)) => {
            ProcessError::UnsupportedFormat(msg)
        }
        other => ProcessError::DecodeFailed(format!("invalid HEIC header: {other}")),
    })?;

    if !info.has_primary_image {
        return Err(ProcessError::UnsupportedFormat(
            "HEIC image sequences without a still primary image are not supported".to_owned(),
        ));
    }
    check_dimensions(info.width, info.height)?;

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| ProcessError::DecodeFailed(format!("seek failed: {e}")))?;

    #[cfg(target_arch = "wasm32")]
    let heic_threads = 1;
    #[cfg(not(target_arch = "wasm32"))]
    let heic_threads = 2;

    let options = heifer::Options::new()
        .with_max_pixels(MAX_PIXELS)
        .with_max_threads(heic_threads)
        .with_fallback_to_coded_color(true);

    let decoded =
        heifer::decode_reader_srgb_rgba8(&mut *reader, &options).map_err(|e| match e {
            heifer::ReadError::Heif(heifer::Error::LimitExceeded(_)) => {
                ProcessError::ImageTooLarge {
                    megapixels: ((info.width as u64) * (info.height as u64)) as f32 / 1_000_000.0,
                }
            }
            heifer::ReadError::Heif(heifer::Error::Unsupported(msg)) => {
                ProcessError::UnsupportedFormat(msg)
            }
            other => ProcessError::DecodeFailed(format!("HEIC decode failed: {other}")),
        })?;

    check_dimensions(decoded.width, decoded.height)?;

    if decoded.has_alpha {
        let rgba =
            RgbaImage::from_raw(decoded.width, decoded.height, decoded.data).ok_or_else(|| {
                ProcessError::DecodeFailed("HEIC RGBA buffer size mismatch".to_owned())
            })?;
        Ok(flatten_alpha_over_black(&rgba))
    } else {
        let width = decoded.width;
        let height = decoded.height;
        let rgb = decoded.into_rgb8();
        RgbImage::from_raw(width, height, rgb)
            .ok_or_else(|| ProcessError::DecodeFailed("HEIC RGB buffer size mismatch".to_owned()))
    }
}

fn decode_jpeg<R: Read>(
    reader: &mut R,
    orientation: u16,
    target: TargetSize,
) -> Result<RgbImage, ProcessError> {
    let mut decoder = jpeg_decoder::Decoder::new(reader);
    decoder
        .read_info()
        .map_err(|e| ProcessError::DecodeFailed(format!("invalid JPEG header: {e}")))?;

    let info = decoder
        .info()
        .ok_or_else(|| ProcessError::DecodeFailed("missing JPEG info".to_owned()))?;
    check_dimensions(info.width as u32, info.height as u32)?;

    let (req_w, req_h) = if orientation >= 5 {
        (target.height, target.width)
    } else {
        (target.width, target.height)
    };
    let req_w = req_w.max(THUMB_SIZE).min(u16::MAX as u32) as u16;
    let req_h = req_h.max(THUMB_SIZE).min(u16::MAX as u32) as u16;

    let (scaled_w, scaled_h) = decoder
        .scale(req_w, req_h)
        .map_err(|e| ProcessError::DecodeFailed(format!("JPEG scale failed: {e}")))?;

    let pixels = decoder
        .decode()
        .map_err(|e| ProcessError::DecodeFailed(format!("JPEG decode failed: {e}")))?;
    let icc = decoder.icc_profile();

    let w = scaled_w as u32;
    let h = scaled_h as u32;

    match info.pixel_format {
        JpegPixelFormat::RGB24 => {
            let mut rgb = pixels;
            if let Some(icc_bytes) = icc.as_deref() {
                apply_icc_rgb(&mut rgb, icc_bytes);
            }
            RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| ProcessError::DecodeFailed("RGB buffer size mismatch".to_owned()))
        }
        JpegPixelFormat::L8 => {
            let mut rgb = Vec::with_capacity(pixels.len() * 3);
            for &l in &pixels {
                rgb.extend_from_slice(&[l, l, l]);
            }
            if let Some(icc_bytes) = icc.as_deref() {
                apply_icc_rgb(&mut rgb, icc_bytes);
            }
            RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| ProcessError::DecodeFailed("L8 buffer size mismatch".to_owned()))
        }
        JpegPixelFormat::L16 => {
            let mut rgb = Vec::with_capacity((pixels.len() / 2) * 3);
            for chunk in pixels.chunks_exact(2) {
                let sample = (u16::from_ne_bytes([chunk[0], chunk[1]]) >> 8) as u8;
                rgb.extend_from_slice(&[sample, sample, sample]);
            }
            if let Some(icc_bytes) = icc.as_deref() {
                apply_icc_rgb(&mut rgb, icc_bytes);
            }
            RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| ProcessError::DecodeFailed("L16 buffer size mismatch".to_owned()))
        }
        JpegPixelFormat::CMYK32 => {
            let rgb = convert_cmyk_to_srgb(&pixels);
            RgbImage::from_raw(w, h, rgb)
                .ok_or_else(|| ProcessError::DecodeFailed("CMYK buffer size mismatch".to_owned()))
        }
    }
}

fn decode_png_or_webp<R: Read + Seek>(
    reader: &mut R,
    format: ImageFormat,
) -> Result<RgbImage, ProcessError> {
    let (w, h) = ImageReader::with_format(BufReader::new(&mut *reader), format)
        .into_dimensions()
        .map_err(|e| ProcessError::DecodeFailed(format!("invalid image header: {e}")))?;
    check_dimensions(w, h)?;

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| ProcessError::DecodeFailed(format!("seek failed: {e}")))?;

    let (dyn_img, icc) = match format {
        ImageFormat::Png => {
            let mut dec = PngDecoder::new(BufReader::new(reader))
                .map_err(|e| ProcessError::DecodeFailed(format!("PNG decode failed: {e}")))?;
            let icc = dec.icc_profile().ok().flatten();
            let img = DynamicImage::from_decoder(dec)
                .map_err(|e| ProcessError::DecodeFailed(format!("PNG decode failed: {e}")))?;
            (img, icc)
        }
        ImageFormat::WebP => {
            let mut dec = WebPDecoder::new(BufReader::new(reader))
                .map_err(|e| ProcessError::DecodeFailed(format!("WebP decode failed: {e}")))?;
            let icc = dec.icc_profile().ok().flatten();
            let img = DynamicImage::from_decoder(dec)
                .map_err(|e| ProcessError::DecodeFailed(format!("WebP decode failed: {e}")))?;
            (img, icc)
        }
        _ => unreachable!(),
    };

    if dyn_img.color().has_alpha() {
        let mut rgba: RgbaImage = dyn_img.into_rgba8();
        if let Some(icc_bytes) = icc.as_deref() {
            apply_icc_rgba(&mut rgba, icc_bytes);
        }
        Ok(flatten_alpha_over_black(&rgba))
    } else {
        let mut rgb = dyn_img.into_rgb8();
        if let Some(icc_bytes) = icc.as_deref() {
            apply_icc_rgb(&mut rgb, icc_bytes);
        }
        Ok(rgb)
    }
}

fn flatten_alpha_over_black(rgba: &RgbaImage) -> RgbImage {
    let (w, h) = rgba.dimensions();
    let src = rgba.as_raw();
    let mut dst = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in src.chunks_exact(4) {
        let a = px[3] as u16;
        if a == 255 {
            dst.extend_from_slice(&px[..3]);
        } else if a == 0 {
            dst.extend_from_slice(&[0, 0, 0]);
        } else {
            let r = ((px[0] as u16 * a + 127) / 255) as u8;
            let g = ((px[1] as u16 * a + 127) / 255) as u8;
            let b = ((px[2] as u16 * a + 127) / 255) as u8;
            dst.extend_from_slice(&[r, g, b]);
        }
    }
    RgbImage::from_raw(w, h, dst).expect("flattened buffer size matches dimensions")
}

fn apply_icc_rgb(rgb: &mut [u8], icc_bytes: &[u8]) {
    let Ok(src_profile) = ColorProfile::new_from_slice(icc_bytes) else {
        warn!("ignoring invalid embedded ICC profile");
        return;
    };
    let dst_profile = ColorProfile::new_srgb();
    let Ok(transform) = src_profile.create_transform_8bit(
        Layout::Rgb,
        &dst_profile,
        Layout::Rgb,
        TransformOptions::default(),
    ) else {
        warn!("could not create RGB->sRGB ICC transform; keeping original pixels");
        return;
    };
    let mut out = vec![0u8; rgb.len()];
    if transform.transform(rgb, &mut out).is_ok() {
        rgb.copy_from_slice(&out);
    }
}

fn apply_icc_rgba(rgba: &mut [u8], icc_bytes: &[u8]) {
    let Ok(src_profile) = ColorProfile::new_from_slice(icc_bytes) else {
        warn!("ignoring invalid embedded ICC profile");
        return;
    };
    let dst_profile = ColorProfile::new_srgb();
    let Ok(transform) = src_profile.create_transform_8bit(
        Layout::Rgba,
        &dst_profile,
        Layout::Rgba,
        TransformOptions::default(),
    ) else {
        warn!("could not create RGBA->sRGB ICC transform; keeping original pixels");
        return;
    };
    let mut out = vec![0u8; rgba.len()];
    if transform.transform(rgba, &mut out).is_ok() {
        rgba.copy_from_slice(&out);
    }
}

fn convert_cmyk_to_srgb(cmyk: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((cmyk.len() / 4) * 3);
    for px in cmyk.chunks_exact(4) {
        let c = px[0] as u16;
        let m = px[1] as u16;
        let y = px[2] as u16;
        let k = px[3] as u16;
        let r = ((c * k + 127) / 255) as u8;
        let g = ((m * k + 127) / 255) as u8;
        let b = ((y * k + 127) / 255) as u8;
        rgb.extend_from_slice(&[r, g, b]);
    }
    rgb
}

fn apply_orientation(img: RgbImage, orientation: u16) -> RgbImage {
    match orientation {
        2 => image::imageops::flip_horizontal(&img),
        3 => image::imageops::rotate180(&img),
        4 => image::imageops::flip_vertical(&img),
        5 => image::imageops::flip_horizontal(&image::imageops::rotate90(&img)),
        6 => image::imageops::rotate90(&img),
        7 => image::imageops::flip_horizontal(&image::imageops::rotate270(&img)),
        8 => image::imageops::rotate270(&img),
        _ => img,
    }
}

fn resize_display(img: &RgbImage, target: TargetSize) -> Result<RgbImage, ProcessError> {
    let src_w = img.width();
    let src_h = img.height();
    let max_w = target.width.max(1);
    let max_h = target.height.max(1);

    if src_w <= max_w && src_h <= max_h {
        return Ok(img.clone());
    }

    let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
    let dst_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
    let dst_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);

    resize_rgb(img, dst_w, dst_h, None)
}

fn resize_thumbnail(img: &RgbImage) -> Result<RgbImage, ProcessError> {
    let src_w = img.width();
    let src_h = img.height();
    let side = src_w.min(src_h);
    let x0 = (src_w - side) / 2;
    let y0 = (src_h - side) / 2;

    if side <= THUMB_SIZE {
        return Ok(image::imageops::crop_imm(img, x0, y0, side, side).to_image());
    }

    resize_rgb(
        img,
        THUMB_SIZE,
        THUMB_SIZE,
        Some((x0 as f64, y0 as f64, side as f64, side as f64)),
    )
}

fn resize_rgb(
    img: &RgbImage,
    dst_w: u32,
    dst_h: u32,
    crop: Option<(f64, f64, f64, f64)>,
) -> Result<RgbImage, ProcessError> {
    let src_fir = FirImageRef::new(img.width(), img.height(), img.as_raw(), PixelType::U8x3)
        .map_err(|e| ProcessError::EncodeFailed(format!("resize source init failed: {e}")))?;
    let mut dst_fir = FirImage::new(dst_w, dst_h, PixelType::U8x3);

    let mut options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    if let Some((left, top, width, height)) = crop {
        options = options.crop(left, top, width, height);
    }

    let mut resizer = Resizer::new();
    resizer
        .resize(&src_fir, &mut dst_fir, &options)
        .map_err(|e| ProcessError::EncodeFailed(format!("resize failed: {e}")))?;

    RgbImage::from_raw(dst_w, dst_h, dst_fir.into_vec())
        .ok_or_else(|| ProcessError::EncodeFailed("resized buffer size mismatch".to_owned()))
}

fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>, ProcessError> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode_image(img)
        .map_err(|e| ProcessError::EncodeFailed(format!("JPEG encode failed: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use image::codecs::png::PngEncoder;
    use image::{ColorType, ImageEncoder, ImageFormat, Rgb, Rgba};
    use tempfile::tempdir;

    use super::*;

    fn default_hints() -> TimeHints {
        TimeHints {
            last_modified: None,
            client_now: None,
            server_time_synced: true,
            timezone: chrono_tz::UTC,
        }
    }

    fn write_temp_file(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Inserts an APP1 EXIF segment immediately after the SOI (`FF D8`) marker of a JPEG.
    fn inject_jpeg_segment(jpeg: &[u8], marker: u8, payload: &[u8]) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let seg_len = (payload.len() + 2) as u16;
        let mut out = Vec::with_capacity(jpeg.len() + payload.len() + 4);
        out.extend_from_slice(&jpeg[..2]);
        out.push(0xFF);
        out.push(marker);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    /// Builds a minimal valid big-endian TIFF/EXIF APP1 payload with optional Orientation,
    /// DateTimeOriginal + OffsetTimeOriginal, DateTimeDigitized + OffsetTimeDigitized, DateTime + OffsetTime.
    fn build_exif_app1(
        orientation: Option<u16>,
        dt_orig: Option<&str>,
        off_orig: Option<&str>,
        dt_dig: Option<&str>,
        dt: Option<&str>,
    ) -> Vec<u8> {
        // TIFF header (8 bytes): "MM" + 42 + IFD0 offset (8)
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"MM");
        tiff.extend_from_slice(&42u16.to_be_bytes());
        tiff.extend_from_slice(&8u32.to_be_bytes());

        let mut ifd0_entries: Vec<(u16, u16, u32, [u8; 4])> = Vec::new();
        let mut exif_ifd_entries: Vec<(u16, u16, u32, [u8; 4])> = Vec::new();
        let mut extra_data: Vec<(usize, Vec<u8>)> = Vec::new(); // (offset_field_pos, bytes)

        if let Some(o) = orientation {
            let mut val = [0u8; 4];
            val[0..2].copy_from_slice(&o.to_be_bytes());
            ifd0_entries.push((0x0112, 3, 1, val)); // Orientation, SHORT
        }

        // We'll place extra data after IFD0 and ExifIFD
        let has_exif_ifd = dt_orig.is_some() || off_orig.is_some() || dt_dig.is_some();
        if has_exif_ifd {
            // Placeholder for ExifIFDPointer (0x8769)
            ifd0_entries.push((0x8769, 4, 1, [0; 4]));
        }

        let mut strings_to_append: Vec<(bool, u16, Vec<u8>)> = Vec::new();
        if let Some(s) = dt {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            strings_to_append.push((false, 0x0132, b)); // DateTime in IFD0
        }
        if let Some(s) = dt_orig {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            strings_to_append.push((true, 0x9003, b)); // DateTimeOriginal in ExifIFD
        }
        if let Some(s) = dt_dig {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            strings_to_append.push((true, 0x9004, b)); // DateTimeDigitized in ExifIFD
        }
        if let Some(s) = off_orig {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            strings_to_append.push((true, 0x9011, b)); // OffsetTimeOriginal in ExifIFD
        }

        for (in_exif, tag, bytes) in &strings_to_append {
            let entry = (*tag, 2u16, bytes.len() as u32, [0u8; 4]);
            if *in_exif {
                exif_ifd_entries.push(entry);
            } else {
                ifd0_entries.push(entry);
            }
        }

        ifd0_entries.sort_by_key(|e| e.0);
        exif_ifd_entries.sort_by_key(|e| e.0);

        let ifd0_size = 2 + ifd0_entries.len() * 12 + 4;
        let exif_ifd_offset = 8 + ifd0_size;
        let exif_ifd_size = if has_exif_ifd {
            2 + exif_ifd_entries.len() * 12 + 4
        } else {
            0
        };
        let mut data_cursor = (exif_ifd_offset + exif_ifd_size) as u32;

        // Write IFD0
        tiff.extend_from_slice(&(ifd0_entries.len() as u16).to_be_bytes());
        for (tag, typ, count, val) in &ifd0_entries {
            tiff.extend_from_slice(&tag.to_be_bytes());
            tiff.extend_from_slice(&typ.to_be_bytes());
            tiff.extend_from_slice(&count.to_be_bytes());
            if *tag == 0x8769 {
                tiff.extend_from_slice(&(exif_ifd_offset as u32).to_be_bytes());
            } else if *typ == 2 && *count > 4 {
                let bytes = strings_to_append
                    .iter()
                    .find(|(in_exif, t, _)| !*in_exif && t == tag)
                    .unwrap()
                    .2
                    .clone();
                tiff.extend_from_slice(&data_cursor.to_be_bytes());
                data_cursor += bytes.len() as u32;
                extra_data.push((0, bytes));
            } else if *typ == 2 {
                let bytes = &strings_to_append
                    .iter()
                    .find(|(in_exif, t, _)| !*in_exif && t == tag)
                    .unwrap()
                    .2;
                let mut inline = [0u8; 4];
                inline[..bytes.len()].copy_from_slice(bytes);
                tiff.extend_from_slice(&inline);
            } else {
                tiff.extend_from_slice(val);
            }
        }
        tiff.extend_from_slice(&0u32.to_be_bytes()); // next IFD

        // Write ExifIFD
        if has_exif_ifd {
            tiff.extend_from_slice(&(exif_ifd_entries.len() as u16).to_be_bytes());
            for (tag, typ, count, _) in &exif_ifd_entries {
                tiff.extend_from_slice(&tag.to_be_bytes());
                tiff.extend_from_slice(&typ.to_be_bytes());
                tiff.extend_from_slice(&count.to_be_bytes());
                let bytes = strings_to_append
                    .iter()
                    .find(|(in_exif, t, _)| *in_exif && t == tag)
                    .unwrap()
                    .2
                    .clone();
                if *count > 4 {
                    tiff.extend_from_slice(&data_cursor.to_be_bytes());
                    data_cursor += bytes.len() as u32;
                    extra_data.push((0, bytes));
                } else {
                    let mut inline = [0u8; 4];
                    inline[..bytes.len()].copy_from_slice(&bytes);
                    tiff.extend_from_slice(&inline);
                }
            }
            tiff.extend_from_slice(&0u32.to_be_bytes());
        }

        for (_, bytes) in extra_data {
            tiff.extend_from_slice(&bytes);
        }

        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        app1
    }

    #[test]
    fn detects_heic_and_rejects_unsupported_formats_by_magic_bytes() {
        let heic_cases: &[&[u8]] = &[
            b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic",
            b"\x00\x00\x00\x18ftypheix\x00\x00\x00\x00mif1heix",
            b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1heic",
            b"\x00\x00\x00\x18ftypmsf1\x00\x00\x00\x00msf1hevc",
            b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomheic",
        ];
        for bytes in heic_cases {
            let fmt = detect_format(bytes).expect("expected HEIC format");
            assert_eq!(fmt, InputFormat::Heic);
        }

        let unsupported_cases: &[&[u8]] = &[
            b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp41",
            b"\x00\x00\x00\x18ftypqt  \x00\x00\x00\x00qt  ",
            b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1",
            b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1avif",
            b"\x1A\x45\xDF\xA3\x93\x42\x82\x88webm",
            b"RIFF\x24\x00\x00\x00AVI LIST",
            b"GIF89a\x01\x00\x01\x00",
            b"%PDF-1.7\n",
            b"  \n<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
            b"<?xml version=\"1.0\"?><svg></svg>",
            b"BM\x00\x00\x00\x00",
            b"II*\x00\x08\x00\x00\x00",
            b"random garbage bytes 12345",
        ];
        for bytes in unsupported_cases {
            let err = detect_format(bytes).unwrap_err();
            assert!(
                matches!(err, ProcessError::UnsupportedFormat(_)),
                "expected UnsupportedFormat, got {err}"
            );
        }
    }

    #[test]
    fn processes_heic_with_exif_datetime_and_irot_and_strips_metadata() {
        let dir = tempdir().unwrap();

        // Build a 64x32 HEIC with EXIF DateTimeOriginal + OffsetTimeOriginal (+02:00)
        // and EXIF Orientation=6 (which must NOT be double-applied on top of HEIF irot).
        let img = heifer::Image::filled(64, 32, 8, [220, 40, 40, 255]);
        let app1 = build_exif_app1(
            Some(6),
            Some("2025:03:20 16:45:00"),
            Some("+02:00"),
            None,
            None,
        );
        // Strip the 6-byte JPEG "Exif\0\0" header to get raw TIFF bytes for HEIF.
        let tiff_exif = app1[6..].to_vec();
        let meta = heifer::Metadata::new().with_exif(tiff_exif);
        let opts = heifer::EncodeOptions::new()
            .with_quality(90)
            .with_speed(heifer::EncodeSpeed::Fastest);
        let heic = heifer::encode_with_metadata(&img, &meta, &opts).unwrap();

        // Apply HEIF container irot=1 (90° CCW) -> displayed dimensions become 32x64.
        let mut patch = heifer::MetadataPatch::new();
        patch.rotation = heifer::TransformAction::Set(1);
        let rotated_heic = heifer::remux_metadata(&heic, &patch).unwrap();

        let path = write_temp_file(dir.path(), "photo.heic", &rotated_heic);
        let res = process_file(
            &path,
            content_photo_id(&rotated_heic),
            TargetSize {
                width: 1920,
                height: 1080,
            },
            default_hints(),
        )
        .unwrap();

        assert_eq!((res.width, res.height), (32, 64));
        assert_eq!(
            res.taken_at,
            Utc.with_ymd_and_hms(2025, 3, 20, 14, 45, 0).unwrap()
        );

        let decoded = image::load_from_memory_with_format(&res.photo_jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let px = decoded.get_pixel(16, 32);
        assert!(px[0] > 180 && px[1] < 80 && px[2] < 80, "px={px:?}");

        // Output JPEGs must be baseline with EXIF and ICC stripped.
        for jpeg in [&res.photo_jpeg, &res.thumb_jpeg] {
            let markers = collect_jpeg_markers(jpeg);
            assert!(markers.contains(&0xC0), "missing SOF0 baseline marker");
            assert!(!markers.contains(&0xE1), "unexpected APP1 EXIF marker");
            assert!(!markers.contains(&0xE2), "unexpected APP2 ICC marker");
        }
    }

    #[test]
    fn processes_heic_alpha_and_display_p3_and_rejects_corrupt_heic() {
        let dir = tempdir().unwrap();

        // 1. Semi-transparent HEIC -> flattened onto black.
        let mut rgba = Vec::with_capacity(64 * 32 * 4);
        for _y in 0..32 {
            for x in 0..64 {
                if x < 32 {
                    rgba.extend_from_slice(&[255, 255, 255, 0]);
                } else {
                    rgba.extend_from_slice(&[20, 220, 20, 255]);
                }
            }
        }
        let opts = heifer::EncodeOptions::new()
            .with_quality(95)
            .with_speed(heifer::EncodeSpeed::Fastest);
        let alpha_heic = heifer::encode_rgba8(64, 32, &rgba, &opts).unwrap();
        let p_alpha = write_temp_file(dir.path(), "alpha.heic", &alpha_heic);
        let res_alpha = process_file(
            &p_alpha,
            content_photo_id(&alpha_heic),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        let out = image::load_from_memory_with_format(&res_alpha.photo_jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let left = out.get_pixel(16, 16);
        let right = out.get_pixel(48, 16);
        assert!(
            left[0] < 15 && left[1] < 15 && left[2] < 15,
            "left={left:?}"
        );
        assert!(right[1] > 180 && right[0] < 60, "right={right:?}");

        // 2. Display P3 ICC profile in HEIC -> converted to sRGB & ICC stripped.
        let p3_profile = ColorProfile::new_display_p3();
        let p3_icc = p3_profile.encode().expect("moxcms encodes Display P3 ICC");
        let p3_img = heifer::Image::filled(32, 32, 8, [200, 100, 50, 255]);
        let p3_meta = heifer::Metadata::new().with_icc_profile(p3_icc);
        let p3_heic = heifer::encode_with_metadata(&p3_img, &p3_meta, &opts).unwrap();
        let p_p3 = write_temp_file(dir.path(), "p3.heic", &p3_heic);
        let res_p3 = process_file(
            &p_p3,
            content_photo_id(&p3_heic),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        let srgb_profile = ColorProfile::new_srgb();
        let transform = p3_profile
            .create_transform_8bit(
                Layout::Rgb,
                &srgb_profile,
                Layout::Rgb,
                TransformOptions::default(),
            )
            .unwrap();
        let mut expected = [0u8; 3];
        transform.transform(&[200, 100, 50], &mut expected).unwrap();
        let decoded_p3 = image::load_from_memory_with_format(&res_p3.photo_jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let px = decoded_p3.get_pixel(16, 16);
        for c in 0..3 {
            let diff = (px[c] as i16 - expected[c] as i16).abs();
            assert!(
                diff <= 10,
                "channel {c}: got {}, expected {}",
                px[c],
                expected[c]
            );
        }
        assert!(!collect_jpeg_markers(&res_p3.photo_jpeg).contains(&0xE2));

        // 3. Corrupt/truncated HEIC header -> DecodeFailed.
        let corrupt = write_temp_file(
            dir.path(),
            "corrupt.heic",
            b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic",
        );
        let err = process_file(
            &corrupt,
            content_photo_id(b"corrupt"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap_err();
        assert!(
            matches!(err, ProcessError::DecodeFailed(_)),
            "expected DecodeFailed, got {err}"
        );
    }

    #[test]
    fn bakes_all_8_exif_orientations() {
        let dir = tempdir().unwrap();

        // Build a 64x32 reference image with 4 distinct 32x16 color quadrants:
        // TL=red, TR=green, BL=blue, BR=yellow
        let mut reference = RgbImage::new(64, 32);
        for y in 0..32 {
            for x in 0..64 {
                let c = match (x < 32, y < 16) {
                    (true, true) => Rgb([240, 20, 20]),
                    (false, true) => Rgb([20, 240, 20]),
                    (true, false) => Rgb([20, 20, 240]),
                    (false, false) => Rgb([240, 240, 20]),
                };
                reference.put_pixel(x, y, c);
            }
        }

        // For each orientation o, apply the inverse transform so baking `o` restores `reference`.
        for orientation in 1u16..=8 {
            let stored = match orientation {
                1 => reference.clone(),
                2 => image::imageops::flip_horizontal(&reference),
                3 => image::imageops::rotate180(&reference),
                4 => image::imageops::flip_vertical(&reference),
                // Inverse of (rotate90 -> flip_h) is (flip_h -> rotate270)
                5 => image::imageops::rotate270(&image::imageops::flip_horizontal(&reference)),
                6 => image::imageops::rotate270(&reference),
                // Inverse of (rotate270 -> flip_h) is (flip_h -> rotate90)
                7 => image::imageops::rotate90(&image::imageops::flip_horizontal(&reference)),
                8 => image::imageops::rotate90(&reference),
                _ => unreachable!(),
            };

            let jpeg_bytes = encode_jpeg(&stored, 95).unwrap();
            let app1 = build_exif_app1(Some(orientation), None, None, None, None);
            let with_exif = inject_jpeg_segment(&jpeg_bytes, 0xE1, &app1);
            let path =
                write_temp_file(dir.path(), &format!("orient_{orientation}.jpg"), &with_exif);

            let res = process_file(
                &path,
                content_photo_id(&with_exif),
                TargetSize {
                    width: 1920,
                    height: 1080,
                },
                default_hints(),
            )
            .unwrap();

            assert_eq!(
                (res.width, res.height),
                (64, 32),
                "orientation {orientation}"
            );

            let decoded = image::load_from_memory_with_format(&res.photo_jpeg, ImageFormat::Jpeg)
                .unwrap()
                .to_rgb8();

            // Sample centers of the 4 quadrants
            let tl = decoded.get_pixel(16, 8);
            let tr = decoded.get_pixel(48, 8);
            let bl = decoded.get_pixel(16, 24);
            let br = decoded.get_pixel(48, 24);

            assert!(
                tl[0] > 200 && tl[1] < 60 && tl[2] < 60,
                "orient {orientation} TL={tl:?}"
            );
            assert!(
                tr[1] > 200 && tr[0] < 60 && tr[2] < 60,
                "orient {orientation} TR={tr:?}"
            );
            assert!(
                bl[2] > 200 && bl[0] < 60 && bl[1] < 60,
                "orient {orientation} BL={bl:?}"
            );
            assert!(
                br[0] > 200 && br[1] > 200 && br[2] < 60,
                "orient {orientation} BR={br:?}"
            );
        }
    }

    #[test]
    fn exif_capture_time_with_offset_and_timezone_and_fallbacks() {
        let dir = tempdir().unwrap();
        let base_img = RgbImage::from_pixel(16, 16, Rgb([100, 120, 140]));
        let base_jpeg = encode_jpeg(&base_img, 90).unwrap();

        // 1. DateTimeOriginal + OffsetTimeOriginal (+02:00)
        let app1 = build_exif_app1(
            None,
            Some("2024:06:15 14:30:00"),
            Some("+02:00"),
            None,
            None,
        );
        let p1 = write_temp_file(
            dir.path(),
            "offset.jpg",
            &inject_jpeg_segment(&base_jpeg, 0xE1, &app1),
        );
        let res1 = process_file(
            &p1,
            content_photo_id(b"1"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        assert_eq!(
            res1.taken_at,
            Utc.with_ymd_and_hms(2024, 6, 15, 12, 30, 0).unwrap()
        );

        // 2. DateTimeOriginal without offset in America/New_York (EDT = UTC-4 in July)
        let app2 = build_exif_app1(None, Some("2024:07:04 20:00:00"), None, None, None);
        let p2 = write_temp_file(
            dir.path(),
            "tz.jpg",
            &inject_jpeg_segment(&base_jpeg, 0xE1, &app2),
        );
        let mut hints_ny = default_hints();
        hints_ny.timezone = chrono_tz::America::New_York;
        let res2 =
            process_file(&p2, content_photo_id(b"2"), TargetSize::default(), hints_ny).unwrap();
        assert_eq!(
            res2.taken_at,
            Utc.with_ymd_and_hms(2024, 7, 5, 0, 0, 0).unwrap()
        );

        // 3. DateTimeDigitized fallback when DateTimeOriginal is absent
        let app3 = build_exif_app1(None, None, None, Some("2023:01:10 10:00:00"), None);
        let p3 = write_temp_file(
            dir.path(),
            "dig.jpg",
            &inject_jpeg_segment(&base_jpeg, 0xE1, &app3),
        );
        let res3 = process_file(
            &p3,
            content_photo_id(b"3"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        assert_eq!(
            res3.taken_at,
            Utc.with_ymd_and_hms(2023, 1, 10, 10, 0, 0).unwrap()
        );

        // 4. No EXIF + server_time_synced = false -> uses last_modified, then client_now
        let p4 = write_temp_file(dir.path(), "noexif.jpg", &base_jpeg);
        let last_mod = Utc.with_ymd_and_hms(2022, 5, 1, 8, 0, 0).unwrap();
        let client_now = Utc.with_ymd_and_hms(2022, 5, 2, 9, 0, 0).unwrap();

        let res4 = process_file(
            &p4,
            content_photo_id(b"4"),
            TargetSize::default(),
            TimeHints {
                last_modified: Some(last_mod),
                client_now: Some(client_now),
                server_time_synced: false,
                timezone: chrono_tz::UTC,
            },
        )
        .unwrap();
        assert_eq!(res4.taken_at, last_mod);

        let res5 = process_file(
            &p4,
            content_photo_id(b"5"),
            TargetSize::default(),
            TimeHints {
                last_modified: None,
                client_now: Some(client_now),
                server_time_synced: false,
                timezone: chrono_tz::UTC,
            },
        )
        .unwrap();
        assert_eq!(res5.taken_at, client_now);
    }

    #[test]
    fn rejects_over_50mp_from_header_without_decoding() {
        let dir = tempdir().unwrap();
        // Minimal JPEG with SOF0 10000 x 6000 (60 MP) and SOS (zero pixel data)
        let mut jpeg = Vec::new();
        jpeg.extend_from_slice(&[0xFF, 0xD8]); // SOI
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]); // SOF0, len 17, 8-bit
        jpeg.extend_from_slice(&6_000u16.to_be_bytes());
        jpeg.extend_from_slice(&10_000u16.to_be_bytes());
        jpeg.extend_from_slice(&[
            0x03, // 3 components
            0x01, 0x11, 0x00, // Y
            0x02, 0x11, 0x01, // Cb
            0x03, 0x11, 0x01, // Cr
        ]);
        // SOS
        jpeg.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00,
        ]);

        let path = write_temp_file(dir.path(), "huge.jpg", &jpeg);
        let err = process_file(
            &path,
            content_photo_id(b"huge"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap_err();

        match err {
            ProcessError::ImageTooLarge { megapixels } => {
                assert!((megapixels - 60.0).abs() < 0.1);
            }
            other => panic!("expected ImageTooLarge, got {other}"),
        }
    }

    #[test]
    fn shrink_only_aspect_ratio_and_thumbnail_and_dct_scale() {
        let dir = tempdir().unwrap();
        let target = TargetSize {
            width: 1920,
            height: 1080,
        };

        // 1. Large 4000x3000 JPEG (uses DCT 1/2 scale -> 2000x1500, then resizes to 1440x1080)
        let big = RgbImage::from_pixel(4000, 3000, Rgb([50, 100, 150]));
        let big_jpeg = encode_jpeg(&big, 80).unwrap();
        let p_big = write_temp_file(dir.path(), "big.jpg", &big_jpeg);
        let res_big =
            process_file(&p_big, content_photo_id(b"big"), target, default_hints()).unwrap();
        assert_eq!((res_big.width, res_big.height), (1440, 1080));

        // 2. Portrait 1000x2000 PNG -> 540x1080
        let portrait = RgbImage::from_pixel(1000, 2000, Rgb([80, 90, 100]));
        let mut portrait_png = Vec::new();
        PngEncoder::new(&mut portrait_png)
            .write_image(portrait.as_raw(), 1000, 2000, ColorType::Rgb8.into())
            .unwrap();
        let p_port = write_temp_file(dir.path(), "port.png", &portrait_png);
        let res_port =
            process_file(&p_port, content_photo_id(b"port"), target, default_hints()).unwrap();
        assert_eq!((res_port.width, res_port.height), (540, 1080));

        // 3. Small 200x150 PNG -> never upscaled (200x150), thumb is 150x150
        let small = RgbImage::from_pixel(200, 150, Rgb([10, 20, 30]));
        let mut small_png = Vec::new();
        PngEncoder::new(&mut small_png)
            .write_image(small.as_raw(), 200, 150, ColorType::Rgb8.into())
            .unwrap();
        let p_small = write_temp_file(dir.path(), "small.png", &small_png);
        let res_small = process_file(
            &p_small,
            content_photo_id(b"small"),
            target,
            default_hints(),
        )
        .unwrap();
        assert_eq!((res_small.width, res_small.height), (200, 150));

        let thumb_small =
            image::load_from_memory_with_format(&res_small.thumb_jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((thumb_small.width(), thumb_small.height()), (150, 150));

        let thumb_big =
            image::load_from_memory_with_format(&res_big.thumb_jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((thumb_big.width(), thumb_big.height()), (320, 320));
    }

    #[test]
    fn flattens_alpha_onto_black_and_reduces_16bit_png() {
        let dir = tempdir().unwrap();

        // Left half: transparent white (255, 255, 255, 0) -> must flatten to black (0, 0, 0)
        // Right half: opaque green (20, 220, 20, 255) -> stays green
        let mut rgba = RgbaImage::new(64, 32);
        for y in 0..32 {
            for x in 0..64 {
                let px = if x < 32 {
                    Rgba([255, 255, 255, 0])
                } else {
                    Rgba([20, 220, 20, 255])
                };
                rgba.put_pixel(x, y, px);
            }
        }
        let mut png_bytes = Vec::new();
        PngEncoder::new(&mut png_bytes)
            .write_image(rgba.as_raw(), 64, 32, ColorType::Rgba8.into())
            .unwrap();
        let p_alpha = write_temp_file(dir.path(), "alpha.png", &png_bytes);
        let res = process_file(
            &p_alpha,
            content_photo_id(b"alpha"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        let out = image::load_from_memory_with_format(&res.photo_jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let left = out.get_pixel(16, 16);
        let right = out.get_pixel(48, 16);
        assert!(
            left[0] < 10 && left[1] < 10 && left[2] < 10,
            "left={left:?}"
        );
        assert!(right[1] > 200 && right[0] < 40, "right={right:?}");

        // 16-bit PNG
        let mut rgb16_bytes = Vec::with_capacity(16 * 16 * 6);
        for _ in 0..(16 * 16) {
            rgb16_bytes.extend_from_slice(&60000u16.to_be_bytes());
            rgb16_bytes.extend_from_slice(&30000u16.to_be_bytes());
            rgb16_bytes.extend_from_slice(&10000u16.to_be_bytes());
        }
        let mut png16 = Vec::new();
        PngEncoder::new(&mut png16)
            .write_image(&rgb16_bytes, 16, 16, ColorType::Rgb16.into())
            .unwrap();
        let p16 = write_temp_file(dir.path(), "16bit.png", &png16);
        let res16 = process_file(
            &p16,
            content_photo_id(b"16bit"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();
        assert_eq!((res16.width, res16.height), (16, 16));
    }

    #[test]
    fn converts_display_p3_icc_profile_to_srgb_and_strips_metadata() {
        let dir = tempdir().unwrap();
        let p3_profile = ColorProfile::new_display_p3();
        let p3_icc = p3_profile.encode().expect("moxcms encodes Display P3 ICC");

        // Saturated P3 green-ish/orange-ish color that shifts noticeably when mapped to sRGB
        let img = RgbImage::from_pixel(32, 32, Rgb([200, 100, 50]));
        let base_jpeg = encode_jpeg(&img, 95).unwrap();

        // Build APP2 ICC_PROFILE chunk: "ICC_PROFILE\0" + chunk_num(1) + total_chunks(1) + icc
        let mut app2 = b"ICC_PROFILE\0\x01\x01".to_vec();
        app2.extend_from_slice(&p3_icc);
        let mut with_meta = inject_jpeg_segment(&base_jpeg, 0xE2, &app2);
        let app1 = build_exif_app1(Some(1), Some("2025:01:01 12:00:00"), None, None, None);
        with_meta = inject_jpeg_segment(&with_meta, 0xE1, &app1);

        let path = write_temp_file(dir.path(), "p3.jpg", &with_meta);
        let res = process_file(
            &path,
            content_photo_id(b"p3"),
            TargetSize::default(),
            default_hints(),
        )
        .unwrap();

        // Verify output pixel matches moxcms Display P3 -> sRGB transform
        let srgb_profile = ColorProfile::new_srgb();
        let transform = p3_profile
            .create_transform_8bit(
                Layout::Rgb,
                &srgb_profile,
                Layout::Rgb,
                TransformOptions::default(),
            )
            .unwrap();
        let mut expected = [0u8; 3];
        transform.transform(&[200, 100, 50], &mut expected).unwrap();

        let decoded = image::load_from_memory_with_format(&res.photo_jpeg, ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8();
        let px = decoded.get_pixel(16, 16);
        for c in 0..3 {
            let diff = (px[c] as i16 - expected[c] as i16).abs();
            assert!(
                diff <= 4,
                "channel {c}: got {}, expected {}",
                px[c],
                expected[c]
            );
        }

        // Verify both output JPEGs are baseline (SOF0) and have no APP1 (EXIF/XMP) or APP2 (ICC)
        for jpeg in [&res.photo_jpeg, &res.thumb_jpeg] {
            let markers = collect_jpeg_markers(jpeg);
            assert!(markers.contains(&0xC0), "missing SOF0 baseline marker");
            assert!(
                !markers.contains(&0xC2),
                "unexpected progressive SOF2 marker"
            );
            assert!(!markers.contains(&0xE1), "unexpected APP1 EXIF/XMP marker");
            assert!(!markers.contains(&0xE2), "unexpected APP2 ICC marker");
        }
    }

    #[test]
    fn converts_adobe_cmyk_to_srgb() {
        // 255 = 0% ink, 0 = 100% ink
        // Cyan=0, Magenta=255, Yellow=255, Black=255 -> pure red (255, 0, 0)? Wait:
        // In Adobe CMYK: C=255 means 0% cyan, C=0 means 100% cyan (absorbs red -> R=0).
        // So R=(0*255)/255=0, G=(255*255)/255=255, B=(255*255)/255=255 -> cyan!
        // And C=255, M=0, Y=0, K=255 -> R=255, G=0, B=0 -> pure red!
        let rgb = convert_cmyk_to_srgb(&[255, 0, 0, 255, 0, 255, 255, 255, 255, 255, 255, 0]);
        assert_eq!(rgb, vec![255, 0, 0, 0, 255, 255, 0, 0, 0]);
    }

    fn collect_jpeg_markers(jpeg: &[u8]) -> Vec<u8> {
        let mut markers = Vec::new();
        let mut i = 0;
        while i + 1 < jpeg.len() {
            if jpeg[i] != 0xFF {
                i += 1;
                continue;
            }
            let m = jpeg[i + 1];
            if m == 0x00 || m == 0xFF {
                i += 1;
                continue;
            }
            markers.push(m);
            if m == 0xD8 || m == 0xD9 || (0xD0..=0xD7).contains(&m) {
                i += 2;
            } else if m == 0xDA {
                // SOS: entropy-coded data follows until EOI
                break;
            } else if i + 3 < jpeg.len() {
                let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
                i += 2 + len;
            } else {
                break;
            }
        }
        markers
    }
}
