use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Multipart, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use moldura_core::storage::free_bytes_at;
use moldura_core::MolduraPaths;
use serde_json::json;
use tracing::warn;
use uuid::Uuid;

use crate::server::WebState;
use crate::update_client::{UpdateClient, UpdateState};

/// Extra RAM headroom kept free in `/tmp` when staging a manual OTA upload.
const RAM_STAGING_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;
/// Minimum free RAM required in `/tmp` when `Content-Length` is absent.
const DEFAULT_RAM_STAGING_MIN_BYTES: u64 = 256 * 1024 * 1024;

struct StagingFileGuard {
    path: PathBuf,
}

impl StagingFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for StagingFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn ram_update_staging_dir() -> PathBuf {
    std::env::var_os("MOLDURA_UPDATE_STAGING_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("moldura-update-staging"))
}

fn existing_ancestor(path: &Path) -> &Path {
    let mut cur = path;
    while !cur.exists() {
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => break,
        }
    }
    cur
}

/// Picks RAM-backed `/tmp/moldura-update-staging` when enough free space is
/// available so rejected/corrupt OTA uploads never write to `/data` flash,
/// falling back to `<data>/.tmp` on very low-RAM systems.
fn choose_staging_dir(paths: &MolduraPaths, expected_bytes: Option<u64>) -> (PathBuf, bool) {
    let ram_dir = ram_update_staging_dir();
    let required = expected_bytes
        .map(|n| n.saturating_add(RAM_STAGING_HEADROOM_BYTES))
        .unwrap_or(DEFAULT_RAM_STAGING_MIN_BYTES);

    let probe = existing_ancestor(&ram_dir);
    let ram_has_room = free_bytes_at(probe).is_ok_and(|free| free >= required);
    if ram_has_room && fs::create_dir_all(&ram_dir).is_ok() {
        return (ram_dir, true);
    }
    (paths.tmp_dir(), false)
}

pub fn router() -> Router<WebState> {
    Router::new()
        .route(
            "/api/update",
            get(get_update_status).post(upload_manual_update),
        )
        .route("/api/update/check", post(trigger_update_check))
        .route("/api/update/install", post(trigger_update_install))
}

fn client_for_state(state: &WebState) -> Arc<UpdateClient> {
    UpdateClient::for_paths(&state.paths, Arc::clone(&state.storage))
}

fn error_response(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

async fn get_update_status(State(state): State<WebState>) -> impl IntoResponse {
    let client = client_for_state(&state);
    Json(client.status().await)
}

async fn trigger_update_check(State(state): State<WebState>) -> Response {
    let client = client_for_state(&state);
    let current = client.status().await;
    if current.state.is_busy() {
        return error_response(StatusCode::CONFLICT, "update operation already in progress");
    }

    if let Err(err) = client.preconditions_for_online_check() {
        return error_response(StatusCode::CONFLICT, format!("{err}"));
    }

    let bg = Arc::clone(&client);
    tokio::spawn(async move {
        if let Err(err) = bg.check_for_update().await {
            warn!(error = %err, "manual update check failed");
        }
    });

    (StatusCode::ACCEPTED, Json(json!({ "status": "checking" }))).into_response()
}

async fn trigger_update_install(State(state): State<WebState>) -> Response {
    let client = client_for_state(&state);
    let current = client.status().await;
    if matches!(
        current.state,
        UpdateState::Installing | UpdateState::Rebooting
    ) {
        return error_response(
            StatusCode::CONFLICT,
            "update installation already in progress",
        );
    }

    // Fast path: bundle already downloaded & verified.
    if current.state == UpdateState::Downloaded {
        match client.stage_pending_install().await {
            Ok(_) => {
                return (
                    StatusCode::ACCEPTED,
                    Json(json!({ "status": "installing" })),
                )
                    .into_response();
            }
            Err(err) => {
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"));
            }
        }
    }

    if current.available.is_some() {
        let bg = Arc::clone(&client);
        tokio::spawn(async move {
            match bg.download_available().await {
                Ok(_) => {
                    if let Err(err) = bg.stage_pending_install().await {
                        warn!(error = %err, "failed to stage downloaded update");
                    }
                }
                Err(err) => {
                    warn!(error = %err, "update download failed during install");
                }
            }
        });
        return (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "downloading" })),
        )
            .into_response();
    }

    error_response(StatusCode::CONFLICT, "no update available to install")
}

async fn upload_manual_update(
    State(state): State<WebState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let client = client_for_state(&state);
    let content_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    if let Some(len) = content_length {
        match state.storage.has_space_for(len) {
            Ok(true) => {}
            Ok(false) => {
                return error_response(
                    StatusCode::INSUFFICIENT_STORAGE,
                    "not enough free space for update",
                );
            }
            Err(err) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("storage check failed: {err}"),
                );
            }
        }
    }

    let (staging_dir, is_ram_staging) = choose_staging_dir(&state.paths, content_length);
    if !is_ram_staging {
        if let Err(err) = fs::create_dir_all(&staging_dir) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create tmp dir: {err}"),
            );
        }
    }

    let tmp_path = staging_dir.join(format!("upload-{}.mup.part", Uuid::new_v4()));
    let _guard = StagingFileGuard::new(tmp_path.clone());

    let mut received_file = false;
    let mut total_bytes = 0u64;

    while let Ok(Some(mut field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("");
        if name != "file" {
            continue;
        }
        received_file = true;

        let mut file = match File::create(&tmp_path) {
            Ok(f) => f,
            Err(err) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to create staging file: {err}"),
                );
            }
        };

        while let Ok(Some(chunk)) = field.chunk().await {
            total_bytes += chunk.len() as u64;
            if let Err(err) = file.write_all(&chunk) {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed writing upload: {err}"),
                );
            }
        }

        let flush_res = if is_ram_staging {
            file.flush()
        } else {
            file.flush().and_then(|_| file.sync_all())
        };
        if let Err(err) = flush_res {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed syncing upload: {err}"),
            );
        }
        break;
    }

    if !received_file || total_bytes == 0 {
        return error_response(StatusCode::BAD_REQUEST, "missing update bundle file");
    }

    match state.storage.has_space_for(total_bytes) {
        Ok(true) => {}
        Ok(false) => {
            return error_response(
                StatusCode::INSUFFICIENT_STORAGE,
                "not enough free space for update",
            );
        }
        Err(err) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("storage check failed: {err}"),
            );
        }
    }

    match client.accept_manual_bundle(&tmp_path).await {
        Ok(_) => {
            let status = client.status().await;
            (StatusCode::OK, Json(status)).into_response()
        }
        Err(err) => error_response(StatusCode::BAD_REQUEST, format!("{err:#}")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request};
    use ed25519_dalek::{Signer, SigningKey};
    use moldura_core::{MolduraPaths, PhotoStorage};
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;
    use tower::ServiceExt;

    use super::*;
    use crate::server::build_router;
    use crate::update_client::{
        encode_hex, BundleManifest, UpdateClientConfig, UpdateStatusResponse,
    };

    struct TestEnv {
        _tmp: TempDir,
        state: WebState,
        signing_key: SigningKey,
    }

    impl TestEnv {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
            let storage = Arc::new(PhotoStorage::new(paths.clone()));
            storage.ensure_dirs().unwrap();
            let writer_lock = Arc::new(storage.acquire_writer_lock().unwrap());

            let signing_key = SigningKey::from_bytes(&[11u8; 32]);
            let pubkey_path = tmp.path().join("update.pub");
            fs::write(
                &pubkey_path,
                encode_hex(signing_key.verifying_key().as_bytes()),
            )
            .unwrap();

            // Pre-register UpdateClient for this isolated data_dir with test pubkey.
            let cfg = UpdateClientConfig {
                update_url: "http://127.0.0.1:9".to_owned(),
                board: "rpi4".to_owned(),
                current_version: "0.1.0".to_owned(),
                slot: "A".to_owned(),
                pubkey_path,
            };
            let client = Arc::new(UpdateClient::with_config(
                paths.clone(),
                Arc::clone(&storage),
                cfg,
            ));
            // Ensure `for_paths` returns this exact test client by inserting via `with_config`?
            // Note: `for_paths` creates its own if not present, so let's set env or
            // test `accept_manual_bundle` + `UpdateClient::for_paths`.
            // Actually, let's check: in parallel tests, env vars are process-global,
            // so we shouldn't rely on env vars. Let's expose a test-only or helper
            // registration? Or `UpdateClient::register_for_tests`!
            drop(client);

            let state = WebState {
                storage,
                writer_lock,
                paths,
                upload_semaphore: Arc::new(Semaphore::new(2)),
                started_at: Instant::now(),
                hostname: "test-frame".to_owned(),
            };
            Self {
                _tmp: tmp,
                state,
                signing_key,
            }
        }
    }

    fn build_mup(signing_key: &SigningKey, version: &str, board: &str) -> Vec<u8> {
        let boot = b"boot-image-bytes";
        let rootfs = b"rootfs-image-bytes";
        let manifest = BundleManifest {
            version: version.to_owned(),
            board: board.to_owned(),
            min_version: "0.1.0".to_owned(),
            boot_sha256: encode_hex(&Sha256::digest(boot)),
            boot_size: boot.len() as u64,
            rootfs_sha256: encode_hex(&Sha256::digest(rootfs)),
            rootfs_size: rootfs.len() as u64,
            notes: "Manual release".to_owned(),
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig_hex = encode_hex(&signing_key.sign(&manifest_bytes).to_bytes());

        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);
            for (name, data) in [
                ("manifest.json", manifest_bytes.as_slice()),
                ("manifest.sig", sig_hex.as_bytes()),
                ("boot.vfat", boot.as_slice()),
                ("rootfs.squashfs", rootfs.as_slice()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, name, data).unwrap();
            }
            builder.finish().unwrap();
        }
        tar_buf
    }

    fn multipart_mup_body(boundary: &str, bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"update.mup\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    }

    #[tokio::test]
    async fn get_status_and_install_conflict_when_empty() {
        let env = TestEnv::new();
        let app = build_router(env.state.clone());

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/update")
                    .header(header::HOST, "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let parsed: UpdateStatusResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed.state, UpdateState::Idle);
        assert_eq!(parsed.slot, "A");

        let install_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/update/install")
                    .header(header::HOST, "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(install_resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn manual_upload_rejects_bad_bundle_and_accepts_signed_bundle() {
        let env = TestEnv::new();
        // Register the client with test pubkey in the registry.
        let pubkey_path = env._tmp.path().join("update.pub");
        let cfg = UpdateClientConfig {
            update_url: "http://127.0.0.1:9".to_owned(),
            board: "rpi4".to_owned(),
            current_version: "0.1.0".to_owned(),
            slot: "A".to_owned(),
            pubkey_path,
        };
        crate::update_client::register_test_client(
            &env.state.paths,
            Arc::clone(&env.state.storage),
            cfg,
        );

        let app = build_router(env.state.clone());
        let boundary = "----MolduraTestBoundary";

        // 1. Corrupt / unsigned upload -> 400 Bad Request, with zero writes to /data
        let bad_body = multipart_mup_body(boundary, b"not a valid tar");
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/update")
                    .header(header::HOST, "localhost")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(bad_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            !env.state.paths.update_dir().exists(),
            "rejected manual update must not create /data/update"
        );
        assert_eq!(
            fs::read_dir(env.state.paths.tmp_dir()).unwrap().count(),
            0,
            "rejected manual update must leave /data/.tmp empty"
        );

        // 2. Valid signed bundle -> 200 OK, state = Downloaded, then POST /api/update/install -> 202
        let mup = build_mup(&env.signing_key, "0.2.0", "rpi4");
        let good_body = multipart_mup_body(boundary, &mup);
        let good_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/update")
                    .header(header::HOST, "localhost")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(good_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good_resp.status(), StatusCode::OK);
        let body = to_bytes(good_resp.into_body(), 64 * 1024).await.unwrap();
        let status: UpdateStatusResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(status.state, UpdateState::Downloaded);
        assert_eq!(status.available.unwrap().version, "0.2.0");

        let install_resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/update/install")
                    .header(header::HOST, "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(install_resp.status(), StatusCode::ACCEPTED);
        assert!(env
            .state
            .paths
            .update_dir()
            .join("pending/moldura-0.2.0-rpi4.mup")
            .exists());
    }
}
