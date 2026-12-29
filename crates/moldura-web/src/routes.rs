use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use moldura_core::{
    format_photo_filename, AppConfig, DataStatus, DisplayInfo, NetworkStatus, PhotoId, PhotoMeta,
    SortOrder,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tracing::{error, warn};
use uuid::Uuid;

use crate::processor::{process_upload, validate_preprocessed_jpeg, TimeHints, THUMB_SIZE};
use crate::server::WebState;

pub const PER_FILE_LIMIT_BYTES: u64 = 50 * 1024 * 1024;
const PREPROCESSED_PHOTO_MAX_BYTES: usize = 10 * 1024 * 1024;
const PREPROCESSED_THUMB_MAX_BYTES: usize = 512 * 1024;
const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

#[derive(RustEmbed)]
#[folder = "../../web"]
struct WebAssets;

pub fn router() -> Router<WebState> {
    Router::new()
        .route("/api/photos", get(list_photos).post(upload_photos))
        .route("/api/photos/{id}", delete(delete_photo))
        .route("/photos/{id}", get(serve_photo))
        .route("/thumbs/{id}", get(serve_thumb))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/status", get(get_status))
}

#[derive(Debug, Serialize)]
struct ApiErrorBody {
    error: String,
}

fn json_error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ApiErrorBody {
            error: message.into(),
        }),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct ListPhotosQuery {
    #[serde(default)]
    pub order: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PhotoResponse {
    pub id: PhotoId,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub thumb_url: String,
}

impl From<PhotoMeta> for PhotoResponse {
    fn from(meta: PhotoMeta) -> Self {
        let id_str = meta.id.as_str().to_owned();
        Self {
            id: meta.id,
            taken_at: meta.taken_at,
            width: meta.width,
            height: meta.height,
            url: format!("/photos/{id_str}"),
            thumb_url: format!("/thumbs/{id_str}"),
        }
    }
}

async fn list_photos(
    State(state): State<WebState>,
    Query(query): Query<ListPhotosQuery>,
) -> Response {
    let sort_order = match query.order.as_deref().unwrap_or("desc") {
        "desc" => SortOrder::NewestFirst,
        "asc" => SortOrder::OldestFirst,
        other => {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("invalid order `{other}`; expected `asc` or `desc`"),
            );
        }
    };

    match state.storage.list_photos(sort_order) {
        Ok(photos) => {
            let body: Vec<PhotoResponse> = photos.into_iter().map(PhotoResponse::from).collect();
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(err) => {
            error!(error = %err, "failed to list photos");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to list photos")
        }
    }
}

#[derive(Debug, Serialize)]
pub struct UploadedPhotoEntry {
    pub id: PhotoId,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub url: String,
    pub thumb_url: String,
    pub duplicate: bool,
}

impl UploadedPhotoEntry {
    fn from_meta(meta: PhotoMeta, duplicate: bool) -> Self {
        let id_str = meta.id.as_str().to_owned();
        Self {
            id: meta.id,
            taken_at: meta.taken_at,
            width: meta.width,
            height: meta.height,
            url: format!("/photos/{id_str}"),
            thumb_url: format!("/thumbs/{id_str}"),
            duplicate,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct UploadErrorEntry {
    pub filename: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct UploadResponse {
    pub uploaded: Vec<UploadedPhotoEntry>,
    pub errors: Vec<UploadErrorEntry>,
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_file(&self.path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                warn!(path = %self.path.display(), error = %err, "failed to remove staging file");
            }
        }
    }
}

struct StagedUpload {
    filename: String,
    guard: TempFileGuard,
    id: PhotoId,
}

struct PreprocessedUpload {
    filename: String,
    source_id: Option<String>,
    taken_at: Option<DateTime<Utc>>,
    photo_jpeg: Option<Vec<u8>>,
    thumb_jpeg: Option<Vec<u8>>,
    error: Option<String>,
}

async fn read_bounded_field(
    mut field: axum::extract::multipart::Field<'_>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| format!("upload stream interrupted: {err}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            while let Ok(Some(_)) = field.chunk().await {}
            return Err(format!("payload too large (max {max_bytes} bytes)"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn upload_photos(State(state): State<WebState>, mut multipart: Multipart) -> Response {
    let mut staged_uploads: Vec<StagedUpload> = Vec::new();
    let mut last_modifieds: Vec<Option<DateTime<Utc>>> = Vec::new();
    let mut client_now: Option<DateTime<Utc>> = None;
    let mut errors: Vec<UploadErrorEntry> = Vec::new();
    let mut is_preprocessed = false;
    let mut pre = PreprocessedUpload {
        filename: "upload.jpg".to_owned(),
        source_id: None,
        taken_at: None,
        photo_jpeg: None,
        thumb_jpeg: None,
        error: None,
    };

    if let Err(err) = tokio::fs::create_dir_all(state.paths.upload_staging_dir()).await {
        error!(error = %err, "failed to create upload staging dir");
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to prepare upload staging directory",
        );
    }

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!("invalid multipart payload: {err}"),
                );
            }
        };

        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "preprocessed" => {
                if let Ok(text) = field.text().await {
                    is_preprocessed = matches!(text.trim(), "1" | "true");
                }
            }
            "source_id" => {
                if let Ok(text) = field.text().await {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        pre.source_id = Some(trimmed.to_owned());
                    }
                }
            }
            "taken_at" => {
                if let Ok(text) = field.text().await {
                    pre.taken_at = parse_timestamp(&text);
                }
            }
            "filename" => {
                if let Ok(text) = field.text().await {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        pre.filename = trimmed.to_owned();
                    }
                }
            }
            "photo" => {
                if let Some(fname) = field.file_name().filter(|s| !s.is_empty()) {
                    if pre.filename == "upload.jpg" {
                        pre.filename = fname.to_owned();
                    }
                }
                match read_bounded_field(field, PREPROCESSED_PHOTO_MAX_BYTES).await {
                    Ok(bytes) => pre.photo_jpeg = Some(bytes),
                    Err(reason) => pre.error = Some(reason),
                }
            }
            "thumb" => match read_bounded_field(field, PREPROCESSED_THUMB_MAX_BYTES).await {
                Ok(bytes) => pre.thumb_jpeg = Some(bytes),
                Err(reason) => pre.error = Some(reason),
            },
            "client_now" => {
                if let Ok(text) = field.text().await {
                    client_now = parse_timestamp(&text);
                }
            }
            "last_modified[]" | "last_modified" => {
                let parsed = field
                    .text()
                    .await
                    .ok()
                    .and_then(|text| parse_timestamp(&text));
                last_modifieds.push(parsed);
            }
            "files[]" | "files" => {
                let filename = field.file_name().unwrap_or("upload.jpg").to_owned();
                match stage_upload_field(&state, field, &filename).await {
                    Ok(staged) => staged_uploads.push(staged),
                    Err(reason) => errors.push(UploadErrorEntry { filename, reason }),
                }
            }
            _ => {
                // Ignore unrecognized fields cleanly.
                let _ = field.bytes().await;
            }
        }
    }

    let target_display = state
        .storage
        .read_display_info()
        .unwrap_or_else(default_display_info);
    let config = state.storage.load_config().unwrap_or_default();
    let timezone = config.tz().unwrap_or(chrono_tz::UTC);
    let server_time_synced = state.paths.time_synced_marker().exists();

    let mut uploaded: Vec<UploadedPhotoEntry> = Vec::new();

    if is_preprocessed {
        handle_preprocessed_upload(
            &state,
            pre,
            target_display,
            client_now,
            &mut uploaded,
            &mut errors,
        );
    }

    for (idx, staged) in staged_uploads.into_iter().enumerate() {
        if let Some(existing) = state.storage.find_by_id(&staged.id) {
            uploaded.push(UploadedPhotoEntry::from_meta(existing, true));
            continue;
        }

        let last_modified = last_modifieds.get(idx).copied().flatten();
        let hints = TimeHints {
            last_modified,
            client_now,
            server_time_synced,
            timezone,
        };

        let permit = match state.upload_semaphore.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                errors.push(UploadErrorEntry {
                    filename: staged.filename,
                    reason: "upload processor shut down".to_owned(),
                });
                continue;
            }
        };

        let source_path = staged.guard.path.clone();
        let id = staged.id.clone();
        let proc_res = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            process_upload(&source_path, id, target_display, hints)
        })
        .await;

        let processed = match proc_res {
            Ok(Ok(processed)) => processed,
            Ok(Err(proc_err)) => {
                errors.push(UploadErrorEntry {
                    filename: staged.filename,
                    reason: proc_err.to_string(),
                });
                continue;
            }
            Err(join_err) => {
                errors.push(UploadErrorEntry {
                    filename: staged.filename,
                    reason: format!("image processing failed: {join_err}"),
                });
                continue;
            }
        };

        match state.storage.commit_photo(
            &state.writer_lock,
            &processed.filename,
            &processed.photo_jpeg,
            &processed.thumb_jpeg,
        ) {
            Ok(meta) => uploaded.push(UploadedPhotoEntry::from_meta(meta, false)),
            Err(err) => {
                error!(filename = %staged.filename, error = %err, "failed to commit photo");
                errors.push(UploadErrorEntry {
                    filename: staged.filename,
                    reason: format!("failed to store photo: {err}"),
                });
            }
        }
    }

    (StatusCode::OK, Json(UploadResponse { uploaded, errors })).into_response()
}

async fn stage_upload_field(
    state: &WebState,
    mut field: axum::extract::multipart::Field<'_>,
    filename: &str,
) -> Result<StagedUpload, String> {
    match state.storage.has_space_for(PER_FILE_LIMIT_BYTES) {
        Ok(true) => {}
        Ok(false) => {
            while let Ok(Some(_)) = field.chunk().await {}
            return Err("storage full".to_owned());
        }
        Err(err) => {
            warn!(error = %err, "failed to check storage headroom");
        }
    }

    let temp_path = state
        .paths
        .upload_staging_dir()
        .join(format!("upload-{}.part", Uuid::new_v4()));
    let guard = TempFileGuard::new(temp_path.clone());

    let mut file = tokio::fs::File::create(&temp_path)
        .await
        .map_err(|e| format!("failed to create staging file: {e}"))?;

    let mut hasher = Sha256::new();
    let mut total_bytes: u64 = 0;

    loop {
        let chunk = match field.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(err) => return Err(format!("upload stream interrupted: {err}")),
        };

        total_bytes = total_bytes.saturating_add(chunk.len() as u64);
        if total_bytes > PER_FILE_LIMIT_BYTES {
            while let Ok(Some(_)) = field.chunk().await {}
            return Err("file too large (max 50 MiB)".to_owned());
        }

        hasher.update(&chunk);
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("failed to write staging file: {e}"))?;
    }

    file.flush()
        .await
        .map_err(|e| format!("failed to flush staging file: {e}"))?;

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    let id = PhotoId::parse(&hex).map_err(|e| format!("invalid hash id: {e}"))?;

    Ok(StagedUpload {
        filename: filename.to_owned(),
        guard,
        id,
    })
}

fn handle_preprocessed_upload(
    state: &WebState,
    pre: PreprocessedUpload,
    target_display: DisplayInfo,
    client_now: Option<DateTime<Utc>>,
    uploaded: &mut Vec<UploadedPhotoEntry>,
    errors: &mut Vec<UploadErrorEntry>,
) {
    let filename = pre.filename;
    if let Some(reason) = pre.error {
        errors.push(UploadErrorEntry { filename, reason });
        return;
    }

    let Some(raw_id) = pre.source_id else {
        errors.push(UploadErrorEntry {
            filename,
            reason: "missing source_id for pre-processed upload".to_owned(),
        });
        return;
    };
    let id = match PhotoId::parse(&raw_id) {
        Ok(id) => id,
        Err(err) => {
            errors.push(UploadErrorEntry {
                filename,
                reason: format!("invalid source_id: {err}"),
            });
            return;
        }
    };

    if let Some(existing) = state.storage.find_by_id(&id) {
        uploaded.push(UploadedPhotoEntry::from_meta(existing, true));
        return;
    }

    let (Some(photo_jpeg), Some(thumb_jpeg)) = (pre.photo_jpeg, pre.thumb_jpeg) else {
        errors.push(UploadErrorEntry {
            filename,
            reason: "missing photo or thumb payload".to_owned(),
        });
        return;
    };

    let needed = (photo_jpeg.len() + thumb_jpeg.len()) as u64;
    match state.storage.has_space_for(needed) {
        Ok(true) => {}
        Ok(false) => {
            errors.push(UploadErrorEntry {
                filename,
                reason: "storage full".to_owned(),
            });
            return;
        }
        Err(err) => {
            warn!(error = %err, "failed to check storage headroom");
        }
    }

    let max_w = target_display.width.max(1920);
    let max_h = target_display.height.max(1920);
    if let Err(err) =
        validate_preprocessed_jpeg(&photo_jpeg, PREPROCESSED_PHOTO_MAX_BYTES, max_w, max_h)
    {
        errors.push(UploadErrorEntry {
            filename,
            reason: format!("invalid pre-processed photo: {err}"),
        });
        return;
    }
    if let Err(err) = validate_preprocessed_jpeg(
        &thumb_jpeg,
        PREPROCESSED_THUMB_MAX_BYTES,
        THUMB_SIZE,
        THUMB_SIZE,
    ) {
        errors.push(UploadErrorEntry {
            filename,
            reason: format!("invalid pre-processed thumbnail: {err}"),
        });
        return;
    }

    let taken_at = pre.taken_at.or(client_now).unwrap_or_else(Utc::now);
    let canonical_filename = format_photo_filename(taken_at, &id);

    match state.storage.commit_photo(
        &state.writer_lock,
        &canonical_filename,
        &photo_jpeg,
        &thumb_jpeg,
    ) {
        Ok(meta) => uploaded.push(UploadedPhotoEntry::from_meta(meta, false)),
        Err(err) => {
            error!(filename = %filename, error = %err, "failed to commit pre-processed photo");
            errors.push(UploadErrorEntry {
                filename,
                reason: format!("failed to store photo: {err}"),
            });
        }
    }
}

async fn delete_photo(
    State(state): State<WebState>,
    AxumPath(raw_id): AxumPath<String>,
) -> Response {
    let Ok(id) = PhotoId::parse(&raw_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    match state.storage.delete_photo(&state.writer_lock, &id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(err) => {
            error!(id = %id, error = %err, "failed to delete photo");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to delete photo")
        }
    }
}

async fn serve_photo(
    State(state): State<WebState>,
    AxumPath(raw_id): AxumPath<String>,
) -> Response {
    serve_image(&state, &raw_id, false).await
}

async fn serve_thumb(
    State(state): State<WebState>,
    AxumPath(raw_id): AxumPath<String>,
) -> Response {
    serve_image(&state, &raw_id, true).await
}

async fn serve_image(state: &WebState, raw_id: &str, is_thumb: bool) -> Response {
    let Ok(id) = PhotoId::parse(raw_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let Some(meta) = state.storage.find_by_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let path = if is_thumb {
        state.paths.thumb_path(&meta.filename)
    } else {
        state.paths.photo_path(&meta.filename)
    };

    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return StatusCode::NOT_FOUND.into_response();
        }
        Err(err) => {
            error!(path = %path.display(), error = %err, "failed to read image file");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(IMMUTABLE_CACHE_CONTROL),
    );
    (StatusCode::OK, headers, bytes).into_response()
}

async fn get_config(State(state): State<WebState>) -> Response {
    match state.storage.load_config() {
        Ok(cfg) => (StatusCode::OK, Json(cfg)).into_response(),
        Err(err) => {
            error!(error = %err, "failed to load config");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to load config")
        }
    }
}

async fn put_config(State(state): State<WebState>, body: Bytes) -> Response {
    let parsed: AppConfig = match serde_json::from_slice(&body) {
        Ok(cfg) => cfg,
        Err(err) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("invalid config JSON: {err}"),
            );
        }
    };

    let validated = match parsed.validate() {
        Ok(cfg) => cfg,
        Err(err) => {
            return json_error(StatusCode::BAD_REQUEST, err.to_string());
        }
    };

    if let Err(err) = state.storage.save_config(&state.writer_lock, &validated) {
        error!(error = %err, "failed to save config");
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save config");
    }

    (StatusCode::OK, Json(validated)).into_response()
}

#[derive(Debug, Serialize)]
pub struct StatusResponse {
    pub display: DisplayInfo,
    pub display_known: bool,
    pub photo_count: usize,
    pub storage_total_bytes: u64,
    pub storage_free_bytes: u64,
    pub uptime_secs: u64,
    pub hostname: String,
    pub network: NetworkStatus,
    pub data_status: DataStatus,
    pub time_synced: bool,
    /// `true` once the Raspberry Pi reported under-voltage since boot.
    pub undervoltage_detected: bool,
    pub version: &'static str,
}

async fn get_status(State(state): State<WebState>) -> Response {
    let (display, display_known) = match state.storage.read_display_info() {
        Some(info) => (info, true),
        None => (default_display_info(), false),
    };

    let photo_count = state
        .storage
        .list_photos(SortOrder::NewestFirst)
        .map(|list| list.len())
        .unwrap_or(0);

    let stats = state.storage.storage_stats().unwrap_or_default();
    let network = state.storage.read_network_status();
    let data_status = state.storage.read_data_status();
    let time_synced = state.paths.time_synced_marker().exists();
    let undervoltage_detected = state.paths.undervoltage_marker().exists();

    let status = StatusResponse {
        display,
        display_known,
        photo_count,
        storage_total_bytes: stats.total_bytes,
        storage_free_bytes: stats.free_bytes,
        uptime_secs: state.started_at.elapsed().as_secs(),
        hostname: state.hostname.clone(),
        network,
        data_status,
        time_synced,
        undervoltage_detected,
        version: option_env!("MOLDURA_VERSION")
            .map(|v| v.trim().strip_prefix('v').unwrap_or(v.trim()))
            .filter(|v| !v.is_empty())
            .unwrap_or(env!("CARGO_PKG_VERSION")),
    };

    (StatusCode::OK, Json(status)).into_response()
}

pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');

    if path.starts_with("api/") || path.starts_with("photos/") || path.starts_with("thumbs/") {
        return json_error(StatusCode::NOT_FOUND, "not found");
    }

    let target = if path.is_empty() { "index.html" } else { path };

    if let Some(asset) = WebAssets::get(target) {
        return asset_response(target, asset.data.into_owned());
    }

    if let Some(index) = WebAssets::get("index.html") {
        return asset_response("index.html", index.data.into_owned());
    }

    StatusCode::NOT_FOUND.into_response()
}

fn asset_response(path: &str, data: Vec<u8>) -> Response {
    let content_type = if path.ends_with(".wasm") {
        "application/wasm".to_owned()
    } else {
        mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string()
    };
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&content_type) {
        headers.insert(header::CONTENT_TYPE, val);
    }
    (StatusCode::OK, headers, data).into_response()
}

pub fn default_display_info() -> DisplayInfo {
    if let Ok(raw) = std::env::var("MOLDURA_DEFAULT_SIZE") {
        if let Some((w, h)) = parse_size_str(&raw) {
            return DisplayInfo {
                width: w,
                height: h,
                rotation_deg: 0,
            };
        }
    }
    DisplayInfo::default()
}

fn parse_size_str(raw: &str) -> Option<(u32, u32)> {
    let lower = raw.trim().to_ascii_lowercase();
    let (w_str, h_str) = lower.split_once('x')?;
    let w: u32 = w_str.trim().parse().ok()?;
    let h: u32 = h_str.trim().parse().ok()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(ms) = trimmed.parse::<i64>() {
        if ms > 0 {
            return DateTime::from_timestamp_millis(ms);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use image::{ImageFormat, Rgb, RgbImage};
    use moldura_core::{DisplayInfo, MolduraPaths, PhotoStorage};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;
    use tower::ServiceExt;

    use super::*;
    use crate::server::build_router;

    struct TestApp {
        _tmp: TempDir,
        state: WebState,
    }

    impl TestApp {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
            let storage = Arc::new(PhotoStorage::new(paths.clone()));
            storage.ensure_dirs().unwrap();
            let writer_lock = Arc::new(storage.acquire_writer_lock().unwrap());
            storage.recover_and_cleanup(&writer_lock).unwrap();

            let state = WebState {
                storage,
                writer_lock,
                paths,
                upload_semaphore: Arc::new(Semaphore::new(2)),
                started_at: Instant::now(),
                hostname: "test-frame".to_owned(),
            };
            Self { _tmp: tmp, state }
        }

        fn router(&self) -> Router {
            build_router(self.state.clone())
        }
    }

    fn make_image_bytes(format: ImageFormat, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut img = RgbImage::new(64, 48);
        for pixel in img.pixels_mut() {
            *pixel = Rgb([r, g, b]);
        }
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, format).unwrap();
        buf.into_inner()
    }

    fn build_multipart_body(boundary: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, filename, data) in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            if let Some(fname) = filename {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{fname}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                    )
                    .as_bytes(),
                );
            } else {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
            }
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn read_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn serves_embedded_web_assets_and_api_404() {
        let app = TestApp::new();

        let res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let ct = res
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("text/html"), "unexpected content-type: {ct}");

        let res_css = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/styles.css")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_css.status(), StatusCode::OK);
        assert!(res_css
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/css"));

        let res_js = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_js.status(), StatusCode::OK);
        let js_ct = res_js
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(js_ct.contains("javascript"), "unexpected js mime: {js_ct}");

        // Unknown non-API path falls back to index.html.
        let res_spa = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/settings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_spa.status(), StatusCode::OK);

        // Unknown /api/* path returns 404 JSON, not index.html.
        let res_api_404 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_api_404.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn upload_dedup_list_serve_and_delete_roundtrip() {
        let app = TestApp::new();
        let jpeg = make_image_bytes(ImageFormat::Jpeg, 200, 40, 40);
        let png = make_image_bytes(ImageFormat::Png, 40, 200, 40);
        let webp = make_image_bytes(ImageFormat::WebP, 40, 40, 200);
        let heic_rgb = vec![180u8; 64 * 48 * 3];
        let heic = heifer::encode_rgb8(
            64,
            48,
            &heic_rgb,
            &heifer::EncodeOptions::new()
                .with_quality(85)
                .with_speed(heifer::EncodeSpeed::Fastest),
        )
        .unwrap();
        let corrupt_heic = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00heic";
        let fake_mp4 = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isom";

        let boundary = "MOLDURATESTBOUNDARY";
        let body = build_multipart_body(
            boundary,
            &[
                ("files[]", Some("one.jpg"), &jpeg),
                ("files[]", Some("two.png"), &png),
                ("files[]", Some("three.webp"), &webp),
                ("files[]", Some("four.heic"), &heic),
                ("files[]", Some("corrupt.heic"), corrupt_heic),
                ("files[]", Some("video.mp4"), fake_mp4),
                ("last_modified[]", None, b"1700000001000"),
                ("last_modified[]", None, b"1700000002000"),
                ("last_modified[]", None, b"1700000003000"),
                ("last_modified[]", None, b"1700000004000"),
                ("client_now", None, b"2024-05-01T12:00:00Z"),
            ],
        );

        let req = Request::builder()
            .header("host", "localhost")
            .method(Method::POST)
            .uri("/api/photos")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body))
            .unwrap();

        let res = app.router().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let json = read_json(res).await;

        let uploaded = json["uploaded"].as_array().unwrap();
        let errors = json["errors"].as_array().unwrap();
        assert_eq!(uploaded.len(), 4);
        assert_eq!(errors.len(), 2);
        assert!(uploaded.iter().all(|e| e["duplicate"] == false));
        assert!(errors[0]["reason"].as_str().unwrap().contains("HEIC"));
        assert!(errors[1]["reason"]
            .as_str()
            .unwrap()
            .contains("unsupported"));

        // Staging dirs must be clean after upload.
        assert_eq!(
            std::fs::read_dir(app.state.paths.upload_staging_dir())
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            std::fs::read_dir(app.state.paths.tmp_dir())
                .unwrap()
                .count(),
            0
        );

        // Re-uploading the same JPEG reports duplicate: true.
        let dup_body = build_multipart_body(boundary, &[("files[]", Some("one.jpg"), &jpeg)]);
        let dup_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(dup_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dup_res.status(), StatusCode::OK);
        let dup_json = read_json(dup_res).await;
        assert_eq!(dup_json["uploaded"].as_array().unwrap().len(), 1);
        assert_eq!(dup_json["uploaded"][0]["duplicate"], true);
        assert_eq!(dup_json["uploaded"][0]["id"], uploaded[0]["id"]);

        // Uploading a duplicate or rejected file must not touch /data/.tmp at all.
        std::fs::remove_dir_all(app.state.paths.tmp_dir()).unwrap();
        let rejected_and_dup = build_multipart_body(
            boundary,
            &[
                ("files[]", Some("dup.jpg"), &jpeg),
                ("files[]", Some("bad.heic"), b"ftypheic"),
                ("files[]", Some("bad.txt"), b"hello world"),
            ],
        );
        let rej_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(rejected_and_dup))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rej_res.status(), StatusCode::OK);
        assert!(
            !app.state.paths.tmp_dir().exists(),
            "rejected/duplicate uploads should stage in RAM, not /data/.tmp"
        );
        assert_eq!(
            std::fs::read_dir(app.state.paths.upload_staging_dir())
                .unwrap()
                .count(),
            0
        );

        // List desc & asc.
        let list_desc = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/photos?order=desc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_desc.status(), StatusCode::OK);
        let desc_arr = read_json(list_desc).await;
        let desc_items = desc_arr.as_array().unwrap();
        assert_eq!(desc_items.len(), 4);

        let list_asc = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/photos?order=asc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_asc.status(), StatusCode::OK);
        let asc_arr = read_json(list_asc).await;
        let asc_items = asc_arr.as_array().unwrap();
        assert_eq!(asc_items[0]["id"], desc_items[3]["id"]);

        // Invalid order returns 400.
        let bad_order = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/photos?order=random")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_order.status(), StatusCode::BAD_REQUEST);

        // Serve photo & thumb with immutable cache headers.
        let first_id = uploaded[0]["id"].as_str().unwrap();
        for path in [format!("/photos/{first_id}"), format!("/thumbs/{first_id}")] {
            let img_res = app
                .router()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri(&path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(img_res.status(), StatusCode::OK);
            assert_eq!(
                img_res
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "image/jpeg"
            );
            assert_eq!(
                img_res
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                IMMUTABLE_CACHE_CONTROL
            );
            let bytes = to_bytes(img_res.into_body(), usize::MAX).await.unwrap();
            assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        }

        // Delete photo -> 204, then 404.
        let del_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::DELETE)
                    .uri(format!("/api/photos/{first_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::NO_CONTENT);

        let del_again = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::DELETE)
                    .uri(format!("/api/photos/{first_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_again.status(), StatusCode::NOT_FOUND);

        let photo_gone = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri(format!("/photos/{first_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(photo_gone.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn config_get_put_clamps_and_validates() {
        let app = TestApp::new();

        let get_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_res.status(), StatusCode::OK);
        let initial = read_json(get_res).await;
        assert_eq!(initial["slideshow_interval_secs"], 10);

        // Out-of-range numbers are clamped.
        let clamped_res = app
            .router()
            .oneshot(
                Request::builder().header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"slideshow_interval_secs":1,"brightness_pct":250,"timezone":"America/New_York"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clamped_res.status(), StatusCode::OK);
        let clamped = read_json(clamped_res).await;
        assert_eq!(clamped["slideshow_interval_secs"], 3);
        assert_eq!(clamped["brightness_pct"], 100);
        assert_eq!(clamped["timezone"], "America/New_York");

        // Malformed HH:MM -> 400 { error }.
        let bad_hhmm = app
            .router()
            .oneshot(
                Request::builder().header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"night_dim":{"enabled":true,"start_hhmm":"25:99","end_hhmm":"07:00","brightness_pct":10}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_hhmm.status(), StatusCode::BAD_REQUEST);
        assert!(read_json(bad_hhmm).await["error"].is_string());

        // Unknown timezone -> 400 { error }.
        let bad_tz = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"timezone":"Mars/Olympus"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_tz.status(), StatusCode::BAD_REQUEST);
        assert!(read_json(bad_tz).await["error"].is_string());

        // Bad JSON type -> 400 { error }.
        let bad_type = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/config")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"slideshow_interval_secs":"fast"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_type.status(), StatusCode::BAD_REQUEST);
        assert!(read_json(bad_type).await["error"].is_string());
    }

    #[tokio::test]
    async fn status_reports_display_known_and_system_fields() {
        let app = TestApp::new();

        let res1 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res1.status(), StatusCode::OK);
        let st1 = read_json(res1).await;
        assert_eq!(st1["display_known"], false);
        assert_eq!(st1["hostname"], "test-frame");
        assert_eq!(st1["photo_count"], 0);
        assert_eq!(st1["time_synced"], false);
        assert_eq!(st1["undervoltage_detected"], false);

        app.state
            .storage
            .write_display_info(&DisplayInfo {
                width: 1280,
                height: 800,
                rotation_deg: 90,
            })
            .unwrap();
        std::fs::write(app.state.paths.time_synced_marker(), b"").unwrap();
        std::fs::write(app.state.paths.undervoltage_marker(), b"").unwrap();

        let res2 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res2.status(), StatusCode::OK);
        let st2 = read_json(res2).await;
        assert_eq!(st2["display_known"], true);
        assert_eq!(st2["display"]["width"], 1280);
        assert_eq!(st2["display"]["height"], 800);
        assert_eq!(st2["display"]["rotation_deg"], 90);
        assert_eq!(st2["time_synced"], true);
        assert_eq!(st2["undervoltage_detected"], true);
    }

    #[tokio::test]
    async fn preprocessed_upload_commits_dedups_and_validates() {
        let app = TestApp::new();
        let make_sized_jpeg = |w: u32, h: u32, rgb: [u8; 3]| -> Vec<u8> {
            let img = RgbImage::from_pixel(w, h, Rgb(rgb));
            let mut out = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Jpeg)
                .unwrap();
            out
        };
        let photo_jpeg = make_sized_jpeg(640, 480, [40, 140, 220]);
        let thumb_jpeg = make_sized_jpeg(320, 320, [40, 140, 220]);
        let boundary = "----MolduraPreprocessedTest";

        let build_body = |source_id: &str, photo: &[u8], thumb: &[u8]| -> Vec<u8> {
            let mut body = Vec::new();
            for (name, val) in [
                ("preprocessed", "1"),
                ("source_id", source_id),
                ("taken_at", "2025-03-10T14:20:30Z"),
                ("filename", "vacation.heic"),
            ] {
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n"
                    )
                    .as_bytes(),
                );
            }
            for (name, fname, data) in
                [("photo", "photo.jpg", photo), ("thumb", "thumb.jpg", thumb)]
            {
                body.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{fname}\"\r\nContent-Type: image/jpeg\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(data);
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            body
        };

        // 1. Valid pre-processed upload commits without re-decoding.
        let res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(build_body(
                        "a1b2c3d4e5f6",
                        &photo_jpeg,
                        &thumb_jpeg,
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let json = read_json(res).await;
        assert_eq!(json["errors"].as_array().unwrap().len(), 0);
        let entry = &json["uploaded"][0];
        assert_eq!(entry["id"], "a1b2c3d4e5f6");
        assert_eq!(entry["duplicate"], false);
        assert_eq!(entry["width"], 640);
        assert_eq!(entry["height"], 480);
        assert_eq!(entry["taken_at"], "2025-03-10T14:20:30Z");

        // 2. Duplicate source_id returns duplicate: true.
        let dup_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(build_body(
                        "a1b2c3d4e5f6",
                        &photo_jpeg,
                        &thumb_jpeg,
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dup_res.status(), StatusCode::OK);
        let dup_json = read_json(dup_res).await;
        assert_eq!(dup_json["uploaded"][0]["duplicate"], true);

        // 3. Invalid non-JPEG payload is rejected cleanly.
        let bad_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(build_body(
                        "112233445566",
                        b"not a jpeg",
                        &thumb_jpeg,
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_res.status(), StatusCode::OK);
        let bad_json = read_json(bad_res).await;
        assert_eq!(bad_json["uploaded"].as_array().unwrap().len(), 0);
        assert_eq!(bad_json["errors"].as_array().unwrap().len(), 1);
    }
}
