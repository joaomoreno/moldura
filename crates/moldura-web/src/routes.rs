use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use moldura_core::{
    AppConfig, DataStatus, DisplayInfo, NetworkStatus, PhotoId, PhotoMeta, SortOrder,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tracing::{error, warn};
use uuid::Uuid;

use crate::processor::{process_upload, TimeHints};
use crate::server::WebState;

pub const PER_FILE_LIMIT_BYTES: u64 = 50 * 1024 * 1024;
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

async fn upload_photos(State(state): State<WebState>, mut multipart: Multipart) -> Response {
    let mut staged_uploads: Vec<StagedUpload> = Vec::new();
    let mut last_modifieds: Vec<Option<DateTime<Utc>>> = Vec::new();
    let mut client_now: Option<DateTime<Utc>> = None;
    let mut errors: Vec<UploadErrorEntry> = Vec::new();

    if let Err(err) = tokio::fs::create_dir_all(state.paths.tmp_dir()).await {
        error!(error = %err, "failed to create tmp dir for upload");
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
        .tmp_dir()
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

async fn serve_photo(State(state): State<WebState>, AxumPath(raw_id): AxumPath<String>) -> Response {
    serve_image(&state, &raw_id, false).await
}

async fn serve_thumb(State(state): State<WebState>, AxumPath(raw_id): AxumPath<String>) -> Response {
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
            return json_error(StatusCode::BAD_REQUEST, format!("invalid config JSON: {err}"));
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
        version: env!("CARGO_PKG_VERSION"),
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
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(mime.as_ref()) {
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
