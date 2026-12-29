use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode as AxumStatus};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use ed25519_dalek::{Signer, SigningKey};
use moldura_core::status::{NetworkState, NetworkStatus};
use moldura_core::{DisplayInfo, MolduraPaths, PhotoStorage};
use moldura_web::auth::AuthState;
use moldura_web::server::{build_router, build_router_with_auth, WebState};
use moldura_web::update_client::{
    encode_hex, BundleManifest, UpdateClient, UpdateClientConfig, UpdateFeed, UpdateState,
    UpdateStatusResponse,
};
use reqwest::header::{COOKIE, HOST, RANGE};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::{RwLock, Semaphore};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn overlay_path(rel: &str) -> PathBuf {
    repo_root()
        .join("buildroot/board/moldura-rpi4/rootfs_overlay")
        .join(rel)
}

fn board_path(rel: &str) -> PathBuf {
    repo_root().join("buildroot/board/moldura-rpi4").join(rel)
}

fn find_moldura_web_bin() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let target_debug = exe.parent()?.parent()?;
    let candidate = target_debug.join("moldura-web");
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

struct UpdateTestServer {
    client_handle: Arc<UpdateClient>,
    base_url: String,
    http: Client,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    server_handle: Option<tokio::task::JoinHandle<()>>,
}

impl UpdateTestServer {
    async fn start(paths: MolduraPaths, update_cfg: UpdateClientConfig, pin: Option<&str>) -> Self {
        let storage = Arc::new(PhotoStorage::new(paths.clone()));
        storage.ensure_dirs().expect("ensure dirs");

        let display = DisplayInfo {
            width: 800,
            height: 480,
            rotation_deg: 0,
        };
        storage
            .write_display_info(&display)
            .expect("write display.json");

        let writer_lock = Arc::new(storage.acquire_writer_lock().expect("acquire writer lock"));
        storage
            .recover_and_cleanup(&writer_lock)
            .expect("initial recovery");

        let client_handle =
            UpdateClient::register_for_paths(&paths, Arc::clone(&storage), update_cfg);

        let state = WebState {
            storage,
            writer_lock,
            paths: paths.clone(),
            upload_semaphore: Arc::new(Semaphore::new(2)),
            started_at: Instant::now(),
            hostname: "moldura-ota-test".to_owned(),
        };

        let router = if let Some(pin_val) = pin {
            let auth = AuthState::new(&paths, "moldura-ota-test", Some(pin_val));
            build_router_with_auth(state, auth)
        } else {
            build_router(state)
        };

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server_handle = tokio::spawn(async move {
            let make_svc = router.into_make_service_with_connect_info::<SocketAddr>();
            let _ = axum::serve(listener, make_svc)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let http = Client::builder()
            .no_proxy()
            .build()
            .expect("build reqwest client");

        Self {
            client_handle,
            base_url,
            http,
            shutdown_tx: Some(shutdown_tx),
            server_handle: Some(server_handle),
        }
    }

    async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.server_handle.take() {
            let _ = handle.await;
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_status(&self) -> UpdateStatusResponse {
        let resp = self
            .http
            .get(self.url("/api/update"))
            .header(HOST, "localhost")
            .send()
            .await
            .expect("GET /api/update");
        assert_eq!(resp.status(), StatusCode::OK);
        resp.json::<UpdateStatusResponse>()
            .await
            .expect("parse UpdateStatusResponse")
    }

    async fn wait_for_status<F>(&self, timeout: Duration, mut pred: F) -> UpdateStatusResponse
    where
        F: FnMut(&UpdateStatusResponse) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let st = self.get_status().await;
            if pred(&st) {
                return st;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for update status; last status: {st:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for UpdateTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

fn mark_online(paths: &MolduraPaths) {
    fs::create_dir_all(paths.run_dir()).expect("create run dir");
    fs::write(paths.time_synced_marker(), b"").expect("write time-synced");
    let net = NetworkStatus {
        state: NetworkState::Connected,
        interface: Some("wlan0".to_owned()),
        ssid: Some("HomeWiFi".to_owned()),
        ip: Some("192.168.1.42".to_owned()),
        hostname: "moldura-ota-test".to_owned(),
        ap: None,
    };
    fs::write(
        paths.network_status_file(),
        serde_json::to_vec(&net).expect("serialize network status"),
    )
    .expect("write network.json");
}

fn build_signed_mup(
    signing_key: &SigningKey,
    version: &str,
    board: &str,
    min_version: &str,
    boot_bytes: &[u8],
    rootfs_bytes: &[u8],
    notes: &str,
) -> Vec<u8> {
    let manifest = BundleManifest {
        version: version.to_owned(),
        board: board.to_owned(),
        min_version: min_version.to_owned(),
        boot_sha256: encode_hex(&Sha256::digest(boot_bytes)),
        boot_size: boot_bytes.len() as u64,
        rootfs_sha256: encode_hex(&Sha256::digest(rootfs_bytes)),
        rootfs_size: rootfs_bytes.len() as u64,
        notes: notes.to_owned(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize manifest");
    let sig_hex = encode_hex(&signing_key.sign(&manifest_bytes).to_bytes());

    let mut tar_buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_buf);
        for (name, data) in [
            ("manifest.json", manifest_bytes.as_slice()),
            ("manifest.sig", sig_hex.as_bytes()),
            ("boot.vfat", boot_bytes),
            ("rootfs.squashfs", rootfs_bytes),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, name, data)
                .expect("append tar entry");
        }
        builder.finish().expect("finish tar");
    }
    tar_buf
}

fn build_multipart_mup(boundary: &str, bytes: &[u8]) -> Vec<u8> {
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

#[derive(Clone)]
struct MockReleasePayload {
    feed_json: Vec<u8>,
    feed_sig: Vec<u8>,
    bundle_name: String,
    bundle: Vec<u8>,
}

struct MockReleaseServer {
    base_url: String,
    payload: Arc<RwLock<MockReleasePayload>>,
    bundle_hits: Arc<AtomicUsize>,
    range_hits: Arc<AtomicUsize>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockReleaseServer {
    async fn start(initial: MockReleasePayload) -> Self {
        let payload = Arc::new(RwLock::new(initial));
        let bundle_hits = Arc::new(AtomicUsize::new(0));
        let range_hits = Arc::new(AtomicUsize::new(0));

        #[derive(Clone)]
        struct SvcState {
            payload: Arc<RwLock<MockReleasePayload>>,
            bundle_hits: Arc<AtomicUsize>,
            range_hits: Arc<AtomicUsize>,
        }

        let svc_state = SvcState {
            payload: Arc::clone(&payload),
            bundle_hits: Arc::clone(&bundle_hits),
            range_hits: Arc::clone(&range_hits),
        };

        let app = Router::new()
            .route(
                "/latest-rpi4.json",
                get(|AxumState(s): AxumState<SvcState>| async move {
                    s.payload.read().await.feed_json.clone()
                }),
            )
            .route(
                "/latest-rpi4.json.sig",
                get(|AxumState(s): AxumState<SvcState>| async move {
                    s.payload.read().await.feed_sig.clone()
                }),
            )
            .route(
                "/{name}",
                get(
                    |AxumState(s): AxumState<SvcState>,
                     axum::extract::Path(name): axum::extract::Path<String>,
                     headers: HeaderMap| async move {
                        let p = s.payload.read().await.clone();
                        if name != p.bundle_name {
                            return Response::builder()
                                .status(AxumStatus::NOT_FOUND)
                                .body(Body::empty())
                                .unwrap();
                        }
                        s.bundle_hits.fetch_add(1, Ordering::SeqCst);
                        let total = p.bundle.len();
                        if let Some(range_val) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
                            if let Some(start_str) = range_val
                                .strip_prefix("bytes=")
                                .and_then(|r| r.strip_suffix('-'))
                            {
                                if let Ok(start) = start_str.parse::<usize>() {
                                    if start < total {
                                        s.range_hits.fetch_add(1, Ordering::SeqCst);
                                        let slice = p.bundle[start..].to_vec();
                                        return Response::builder()
                                            .status(AxumStatus::PARTIAL_CONTENT)
                                            .header(
                                                "content-range",
                                                format!("bytes {start}-{}/{total}", total - 1),
                                            )
                                            .body(Body::from(slice))
                                            .unwrap();
                                    }
                                }
                            }
                        }
                        Response::builder()
                            .status(AxumStatus::OK)
                            .body(Body::from(p.bundle))
                            .unwrap()
                    },
                ),
            )
            .with_state(svc_state);

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock release server");
        let addr = listener.local_addr().expect("mock release addr");
        let base_url = format!("http://{addr}");

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        Self {
            base_url,
            payload,
            bundle_hits,
            range_hits,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    async fn set_payload(&self, next: MockReleasePayload) {
        *self.payload.write().await = next;
    }
}

impl Drop for MockReleaseServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Writes a small wrapper around the real `slots.sh` that substitutes only
/// `moldura_prepare_slot_boot` (which mounts vfat block devices as root) with
/// a call to the real `moldura_prepare_slot_boot_dir` on plain test directories.
fn write_slots_wrapper(work_dir: &Path, target_boot_dir: &Path, active_boot_dir: &Path) -> PathBuf {
    let real_slots = overlay_path("usr/lib/moldura/slots.sh");
    let wrapper = work_dir.join("slots-wrapper.sh");
    let script = format!(
        "#!/bin/sh\n. '{}'\nmoldura_prepare_slot_boot() {{\n  moldura_prepare_slot_boot_dir '{}' \"$1\" '{}'\n}}\n",
        real_slots.display(),
        target_boot_dir.display(),
        active_boot_dir.display(),
    );
    fs::write(&wrapper, script).expect("write slots wrapper");
    wrapper
}

fn write_stub_reboot(work_dir: &Path, record_file: &Path) -> PathBuf {
    let bin = work_dir.join("moldura-reboot-stub");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nexit 0\n",
        record_file.display()
    );
    fs::write(&bin, script).expect("write stub reboot");
    let mut perms = fs::metadata(&bin).expect("stat stub reboot").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&bin, perms).expect("chmod stub reboot");
    bin
}

/// Full end-to-end OTA lifecycle:
/// `make-update-bundle.sh` -> HTTP feed check -> resumable Range download ->
/// pending stage -> `moldura-update` (signature, read-back sha256, cmdline/usercfg,
/// autoboot `[tryboot]`, `moldura-reboot "0 tryboot"`) -> live `GET /api/update`
/// disk refresh -> reboot into slot B (`MOLDURA_TRYBOOT=1`) -> `S90moldura-commit`
/// health checks -> committed `autoboot.txt` & status cleanup.
#[tokio::test]
async fn e2e_online_ota_check_resume_install_and_tryboot_commit() {
    let tmp = TempDir::new().expect("create tempdir");
    let data_dir = tmp.path().join("data");
    let run_dir = tmp.path().join("run");
    let paths = MolduraPaths::new(data_dir.clone(), run_dir.clone());

    // 1. Build a real signed release using `scripts/make-update-bundle.sh`.
    let key_prefix = tmp.path().join("ota-signing");
    let keygen_out = Command::new("sh")
        .arg(repo_root().join("scripts/make-update-bundle.sh"))
        .arg("--keygen")
        .arg(&key_prefix)
        .output()
        .expect("run make-update-bundle.sh --keygen");
    assert!(
        keygen_out.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen_out.stderr)
    );
    let priv_key_path = tmp.path().join("ota-signing.key");
    let pub_key_path = tmp.path().join("ota-signing.pub");
    assert!(priv_key_path.exists() && pub_key_path.exists());

    let boot_bytes = vec![0xA5u8; 64 * 1024];
    let rootfs_bytes = vec![0x5Au8; 128 * 1024];
    let boot_src = tmp.path().join("boot.vfat");
    let rootfs_src = tmp.path().join("rootfs.squashfs");
    fs::write(&boot_src, &boot_bytes).expect("write boot.vfat");
    fs::write(&rootfs_src, &rootfs_bytes).expect("write rootfs.squashfs");

    // Start mock release server first so we know its ephemeral base URL.
    let release_srv = MockReleaseServer::start(MockReleasePayload {
        feed_json: Vec::new(),
        feed_sig: Vec::new(),
        bundle_name: String::new(),
        bundle: Vec::new(),
    })
    .await;

    let ota_out_dir = tmp.path().join("ota-release");
    let bundle_out = Command::new("sh")
        .arg(repo_root().join("scripts/make-update-bundle.sh"))
        .args([
            "--version",
            "0.2.0",
            "--board",
            "rpi4",
            "--min-version",
            "0.1.0",
            "--boot",
        ])
        .arg(&boot_src)
        .arg("--rootfs")
        .arg(&rootfs_src)
        .arg("--key")
        .arg(&priv_key_path)
        .args(["--url-base", &release_srv.base_url])
        .args(["--notes", "End-to-end OTA release"])
        .arg("--out-dir")
        .arg(&ota_out_dir)
        .output()
        .expect("run make-update-bundle.sh");
    assert!(
        bundle_out.status.success(),
        "make-update-bundle.sh failed: {}",
        String::from_utf8_lossy(&bundle_out.stderr)
    );

    let bundle_bytes =
        fs::read(ota_out_dir.join("moldura-0.2.0-rpi4.mup")).expect("read built .mup");
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: fs::read(ota_out_dir.join("latest-rpi4.json")).expect("read feed json"),
            feed_sig: fs::read(ota_out_dir.join("latest-rpi4.json.sig")).expect("read feed sig"),
            bundle_name: "moldura-0.2.0-rpi4.mup".to_owned(),
            bundle: bundle_bytes.clone(),
        })
        .await;

    // 2. Start slot A moldura-web server (v0.1.0).
    let cfg_slot_a = UpdateClientConfig {
        update_url: release_srv.base_url.clone(),
        board: "rpi4".to_owned(),
        current_version: "0.1.0".to_owned(),
        slot: "A".to_owned(),
        pubkey_path: pub_key_path.clone(),
    };
    let srv_a = UpdateTestServer::start(paths.clone(), cfg_slot_a, None).await;

    // Initial state is idle on slot A.
    let initial = srv_a.get_status().await;
    assert_eq!(initial.state, UpdateState::Idle);
    assert_eq!(initial.current_version, "0.1.0");
    assert_eq!(initial.slot, "A");
    assert!(initial.available.is_none());

    // Precondition guard: check fails with 409 before time-synced & connected network.
    let pre_check = srv_a
        .http
        .post(srv_a.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .expect("POST /api/update/check precondition");
    assert_eq!(pre_check.status(), StatusCode::CONFLICT);

    // Install fails with 409 when no update is available.
    let pre_install = srv_a
        .http
        .post(srv_a.url("/api/update/install"))
        .header(HOST, "localhost")
        .send()
        .await
        .expect("POST /api/update/install precondition");
    assert_eq!(pre_install.status(), StatusCode::CONFLICT);

    // 3. Mark clock synced + network connected, trigger online check.
    mark_online(&paths);
    let check_resp = srv_a
        .http
        .post(srv_a.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .expect("POST /api/update/check");
    assert_eq!(check_resp.status(), StatusCode::ACCEPTED);

    let after_check = srv_a
        .wait_for_status(Duration::from_secs(5), |st| {
            st.state == UpdateState::Idle && st.available.is_some()
        })
        .await;
    let avail = after_check.available.expect("available update");
    assert_eq!(avail.version, "0.2.0");
    assert_eq!(avail.notes, "End-to-end OTA release");
    assert!(after_check.last_check_at.is_some());
    assert!(
        !paths.update_dir().join("status.json").exists(),
        "ephemeral check state must not write status.json to flash"
    );

    // 4. Pre-seed partial download to verify HTTP Range resume during install.
    let split = bundle_bytes.len() / 2;
    fs::write(
        paths.tmp_dir().join("update-0.2.0.mup.part"),
        &bundle_bytes[..split],
    )
    .expect("seed partial .mup.part");

    let install_resp = srv_a
        .http
        .post(srv_a.url("/api/update/install"))
        .header(HOST, "localhost")
        .send()
        .await
        .expect("POST /api/update/install");
    assert_eq!(install_resp.status(), StatusCode::ACCEPTED);
    let install_body: Value = install_resp.json().await.expect("parse install body");
    assert_eq!(install_body["status"], "downloading");

    let after_stage = srv_a
        .wait_for_status(Duration::from_secs(10), |st| {
            st.state == UpdateState::Installing
        })
        .await;
    assert_eq!(after_stage.state, UpdateState::Installing);
    assert_eq!(release_srv.bundle_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        release_srv.range_hits.load(Ordering::SeqCst),
        1,
        "download should resume via HTTP Range"
    );

    let pending_bundle = paths.update_dir().join("pending/moldura-0.2.0-rpi4.mup");
    assert!(
        pending_bundle.exists(),
        "pending bundle should be staged at {}",
        pending_bundle.display()
    );
    assert!(paths.update_dir().join("status.json").exists());

    // While installing, concurrent check & install requests must be rejected with 409.
    let busy_check = srv_a
        .http
        .post(srv_a.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(busy_check.status(), StatusCode::CONFLICT);
    let busy_install = srv_a
        .http
        .post(srv_a.url("/api/update/install"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap_or_else(|e| panic!("busy install failed: {e}"));
    assert_eq!(busy_install.status(), StatusCode::CONFLICT);

    // 5. Run the real `moldura-update` installer against simulated slot B partitions.
    let cfg_dir = tmp.path().join("cfg");
    let dt_root = tmp.path().join("dt-new");
    let target_boot_dir = tmp.path().join("slot-b-boot-dir");
    let active_boot_dir = tmp.path().join("slot-a-boot-dir");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(dt_root.join("chosen/bootloader")).unwrap();
    fs::create_dir_all(&target_boot_dir).unwrap();
    fs::create_dir_all(&active_boot_dir).unwrap();

    // New EEPROM build timestamp (2021-12-26 > 2021-12-02)
    fs::write(
        dt_root.join("chosen/bootloader/build-timestamp"),
        [0x61, 0xc8, 0xf2, 0x40],
    )
    .unwrap();
    fs::copy(
        board_path("cmdline.txt"),
        target_boot_dir.join("cmdline.txt"),
    )
    .unwrap();
    fs::write(
        active_boot_dir.join("usercfg.txt"),
        "dtoverlay=vc4-kms-dsi-7inch\n",
    )
    .unwrap();

    let slot_b_boot_dev = tmp.path().join("boot_b.img");
    let slot_b_rootfs_dev = tmp.path().join("rootfs_b.img");
    let slots_wrapper = write_slots_wrapper(tmp.path(), &target_boot_dir, &active_boot_dir);
    let reboot_record = tmp.path().join("reboot-args.txt");
    let stub_reboot = write_stub_reboot(tmp.path(), &reboot_record);

    let mut update_cmd = Command::new("sh");
    update_cmd
        .arg(overlay_path("usr/sbin/moldura-update"))
        .arg(&pending_bundle)
        .env("MOLDURA_DATA_DIR", &data_dir)
        .env("MOLDURA_RUN_DIR", &run_dir)
        .env("MOLDURA_UPDATE_PUBKEY", &pub_key_path)
        .env("MOLDURA_BOARD", "rpi4")
        .env("MOLDURA_VERSION", "0.1.0")
        .env("MOLDURA_CURRENT_SLOT", "A")
        .env("MOLDURA_BOOT_B_DEV", &slot_b_boot_dev)
        .env("MOLDURA_ROOTFS_B_DEV", &slot_b_rootfs_dev)
        .env("MOLDURA_DISK_LIB", tmp.path().join("no-disk-lib"))
        .env("MOLDURA_SLOTS_LIB", &slots_wrapper)
        .env("MOLDURA_CFG_DIR", &cfg_dir)
        .env("MOLDURA_DT_ROOT", &dt_root)
        .env("MOLDURA_REBOOT_BIN", &stub_reboot);
    if let Some(web_bin) = find_moldura_web_bin() {
        update_cmd.env("MOLDURA_WEB_BIN", web_bin);
    } else {
        update_cmd.env("MOLDURA_WEB_BIN", tmp.path().join("no-web-bin"));
    }

    let update_out = update_cmd.output().expect("run moldura-update");
    assert!(
        update_out.status.success(),
        "moldura-update failed: stdout={} stderr={}",
        String::from_utf8_lossy(&update_out.stdout),
        String::from_utf8_lossy(&update_out.stderr)
    );

    // Verify slot B images, cmdline.txt patching, usercfg carry-over, trial markers, autoboot, reboot args.
    assert_eq!(fs::read(&slot_b_boot_dev).unwrap(), boot_bytes);
    assert_eq!(fs::read(&slot_b_rootfs_dev).unwrap(), rootfs_bytes);
    assert!(fs::read_to_string(target_boot_dir.join("cmdline.txt"))
        .unwrap()
        .contains("root=PARTUUID=4d4f4c44-5552-4100-0000-000000000005"));
    assert_eq!(
        fs::read_to_string(target_boot_dir.join("usercfg.txt")).unwrap(),
        "dtoverlay=vc4-kms-dsi-7inch\n"
    );
    assert_eq!(
        fs::read_to_string(paths.update_dir().join("trial-version"))
            .unwrap()
            .trim(),
        "0.2.0"
    );
    assert_eq!(
        fs::read_to_string(paths.update_dir().join("trial-slot"))
            .unwrap()
            .trim(),
        "B"
    );
    assert_eq!(
        fs::read_to_string(paths.update_dir().join("pre-update-network"))
            .unwrap()
            .trim(),
        "connected"
    );
    assert_eq!(
        fs::read_to_string(cfg_dir.join("autoboot.txt")).unwrap(),
        "[all]\ntryboot_a_b=1\nboot_partition=2\n[tryboot]\nboot_partition=3\n"
    );
    assert!(!pending_bundle.exists(), "pending bundle must be deleted");
    assert_eq!(
        fs::read_to_string(&reboot_record).unwrap().trim(),
        "0 tryboot"
    );

    // Running moldura-web server must refresh from disk and report `rebooting`.
    let rebooting_status = srv_a.get_status().await;
    assert_eq!(rebooting_status.state, UpdateState::Rebooting);
    assert_eq!(rebooting_status.progress_pct, 100);

    // Shut down slot A server cleanly (releasing writer_lock) to simulate reboot into slot B.
    srv_a.shutdown().await;

    // 6. Boot into slot B (v0.2.0) under tryboot and run `S90moldura-commit`.
    let cfg_slot_b = UpdateClientConfig {
        update_url: release_srv.base_url.clone(),
        board: "rpi4".to_owned(),
        current_version: "0.2.0".to_owned(),
        slot: "B".to_owned(),
        pubkey_path: pub_key_path.clone(),
    };
    let srv_b = UpdateTestServer::start(paths.clone(), cfg_slot_b, None).await;
    mark_online(&paths);
    fs::write(run_dir.join("data-status"), "ok\n").unwrap();
    fs::write(run_dir.join("display.heartbeat"), "alive\n").unwrap();

    let commit_status = tokio::process::Command::new("sh")
        .arg(overlay_path("etc/init.d/S90moldura-commit"))
        .arg("start")
        .env("MOLDURA_DATA_DIR", &data_dir)
        .env("MOLDURA_RUN_DIR", &run_dir)
        .env("MOLDURA_DISK_LIB", tmp.path().join("no-disk-lib"))
        .env(
            "MOLDURA_SLOTS_LIB",
            overlay_path("usr/lib/moldura/slots.sh"),
        )
        .env("MOLDURA_CFG_DIR", &cfg_dir)
        .env("MOLDURA_TRYBOOT", "1")
        .env("MOLDURA_NO_REBOOT", "1")
        .env("MOLDURA_API_STATUS_URL", srv_b.url("/api/status"))
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .env_remove("https_proxy")
        .env_remove("HTTPS_PROXY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .expect("run S90moldura-commit start");
    assert!(commit_status.success(), "S90moldura-commit start failed");

    let committed = srv_b
        .wait_for_status(Duration::from_secs(10), |st| {
            st.state == UpdateState::Committed
        })
        .await;
    assert_eq!(committed.current_version, "0.2.0");
    assert_eq!(committed.slot, "B");
    assert_eq!(committed.progress_pct, 100);

    // Verify autoboot.txt now commits slot B (partition 3) as default.
    assert_eq!(
        fs::read_to_string(cfg_dir.join("autoboot.txt")).unwrap(),
        "[all]\ntryboot_a_b=1\nboot_partition=3\n[tryboot]\nboot_partition=2\n"
    );
    assert!(!paths.update_dir().join("trial-version").exists());
    assert!(!paths.update_dir().join("trial-slot").exists());
    assert!(!paths.update_dir().join("pre-update-network").exists());
    assert!(!paths.update_dir().join("rolled-back-version").exists());
}

/// Manual `.mup` upload flow with PIN authentication:
/// unauthenticated 401 -> login -> reject corrupt/wrong-board/min_version bundles
/// with zero writes to `/data` -> accept signed same-version reinstall -> fast-path
/// install -> verify with `moldura-update --verify-only`.
#[tokio::test]
async fn e2e_manual_upload_with_pin_auth_and_validation() {
    let tmp = TempDir::new().expect("create tempdir");
    let data_dir = tmp.path().join("data");
    let run_dir = tmp.path().join("run");
    let paths = MolduraPaths::new(data_dir.clone(), run_dir.clone());

    let signing_key = SigningKey::from_bytes(&[23u8; 32]);
    let pubkey_path = tmp.path().join("update.pub");
    fs::write(
        &pubkey_path,
        encode_hex(signing_key.verifying_key().as_bytes()),
    )
    .unwrap();

    let cfg = UpdateClientConfig {
        update_url: "http://127.0.0.1:9".to_owned(),
        board: "rpi4".to_owned(),
        current_version: "0.2.0".to_owned(),
        slot: "A".to_owned(),
        pubkey_path: pubkey_path.clone(),
    };
    let srv = UpdateTestServer::start(paths.clone(), cfg, Some("4242")).await;

    // 1. All update endpoints must reject unauthenticated requests with 401.
    for (method, path) in [
        (reqwest::Method::GET, "/api/update"),
        (reqwest::Method::POST, "/api/update/check"),
        (reqwest::Method::POST, "/api/update/install"),
        (reqwest::Method::POST, "/api/update"),
    ] {
        let resp = srv
            .http
            .request(method, srv.url(path))
            .header(HOST, "moldura-ota-test.local")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "path {path}");
    }

    // 2. Authenticate with PIN.
    let login = srv
        .http
        .post(srv.url("/api/session"))
        .header(HOST, "moldura-ota-test.local")
        .json(&serde_json::json!({ "pin": "4242" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::NO_CONTENT);
    let cookie = login
        .headers()
        .get("set-cookie")
        .expect("set-cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let boundary = "----MolduraManualE2E";

    // 3. Corrupt bundle -> 400, zero writes to /data/update and /data/.tmp.
    let bad_resp = srv
        .http
        .post(srv.url("/api/update"))
        .header(HOST, "moldura-ota-test.local")
        .header(COOKIE, &cookie)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_multipart_mup(boundary, b"corrupt-not-a-tar"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert!(!paths.update_dir().exists());
    assert_eq!(fs::read_dir(paths.tmp_dir()).unwrap().count(), 0);

    // 4. Wrong board -> 400, zero writes to /data/update.
    let wrong_board_mup = build_signed_mup(
        &signing_key,
        "0.3.0",
        "qemu",
        "0.1.0",
        b"boot",
        b"rootfs",
        "Wrong board",
    );
    let wrong_board_resp = srv
        .http
        .post(srv.url("/api/update"))
        .header(HOST, "moldura-ota-test.local")
        .header(COOKIE, &cookie)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_multipart_mup(boundary, &wrong_board_mup))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_board_resp.status(), StatusCode::BAD_REQUEST);
    assert!(!paths.update_dir().exists());

    // 5. min_version > current_version -> 400.
    let too_old_mup = build_signed_mup(
        &signing_key,
        "0.6.0",
        "rpi4",
        "0.5.0",
        b"boot",
        b"rootfs",
        "Requires 0.5.0",
    );
    let too_old_resp = srv
        .http
        .post(srv.url("/api/update"))
        .header(HOST, "moldura-ota-test.local")
        .header(COOKIE, &cookie)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_multipart_mup(boundary, &too_old_mup))
        .send()
        .await
        .unwrap();
    assert_eq!(too_old_resp.status(), StatusCode::BAD_REQUEST);
    assert!(!paths.update_dir().exists());

    // 6. Valid signed same-version reinstall (0.2.0 on 0.2.0) -> 200 OK, state = Downloaded.
    let good_mup = build_signed_mup(
        &signing_key,
        "0.2.0",
        "rpi4",
        "0.1.0",
        b"manual-boot-bytes",
        b"manual-rootfs-bytes",
        "Manual reinstall",
    );
    let good_resp = srv
        .http
        .post(srv.url("/api/update"))
        .header(HOST, "moldura-ota-test.local")
        .header(COOKIE, &cookie)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_multipart_mup(boundary, &good_mup))
        .send()
        .await
        .unwrap();
    assert_eq!(good_resp.status(), StatusCode::OK);
    let uploaded_status: UpdateStatusResponse = good_resp.json().await.unwrap();
    assert_eq!(uploaded_status.state, UpdateState::Downloaded);
    assert_eq!(uploaded_status.available.unwrap().version, "0.2.0");

    // 7. Fast-path install -> 202 Accepted ("installing"), staged in pending/.
    let install_resp = srv
        .http
        .post(srv.url("/api/update/install"))
        .header(HOST, "moldura-ota-test.local")
        .header(COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(install_resp.status(), StatusCode::ACCEPTED);
    let install_json: Value = install_resp.json().await.unwrap();
    assert_eq!(install_json["status"], "installing");

    let pending_bundle = paths.update_dir().join("pending/moldura-0.2.0-rpi4.mup");
    assert!(pending_bundle.exists());

    // 8. Verify staged bundle with `moldura-update --verify-only`.
    let mut verify_cmd = Command::new("sh");
    verify_cmd
        .arg(overlay_path("usr/sbin/moldura-update"))
        .arg("--verify-only")
        .arg(&pending_bundle)
        .env("MOLDURA_DATA_DIR", &data_dir)
        .env("MOLDURA_RUN_DIR", &run_dir)
        .env("MOLDURA_UPDATE_PUBKEY", &pubkey_path)
        .env("MOLDURA_BOARD", "rpi4")
        .env("MOLDURA_VERSION", "0.2.0")
        .env("MOLDURA_DISK_LIB", tmp.path().join("no-disk-lib"))
        .env(
            "MOLDURA_SLOTS_LIB",
            overlay_path("usr/lib/moldura/slots.sh"),
        );
    if let Some(web_bin) = find_moldura_web_bin() {
        verify_cmd.env("MOLDURA_WEB_BIN", web_bin);
    } else {
        verify_cmd.env("MOLDURA_WEB_BIN", tmp.path().join("no-web-bin"));
    }
    let verify_out = verify_cmd
        .output()
        .expect("run moldura-update --verify-only");
    assert!(
        verify_out.status.success(),
        "moldura-update --verify-only failed: {}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    assert!(String::from_utf8_lossy(&verify_out.stdout).contains("Verified bundle v0.2.0 (rpi4)"));
}

/// Online error handling & rejection paths:
/// up-to-date feed -> tampered feed signature -> corrupted bundle download (sha256 mismatch) ->
/// old RPi4 EEPROM rejection in `moldura-update` reflected via `GET /api/update`.
#[tokio::test]
async fn e2e_update_error_and_rejection_paths() {
    let tmp = TempDir::new().expect("create tempdir");
    let data_dir = tmp.path().join("data");
    let run_dir = tmp.path().join("run");
    let paths = MolduraPaths::new(data_dir.clone(), run_dir.clone());

    let signing_key = SigningKey::from_bytes(&[31u8; 32]);
    let pubkey_path = tmp.path().join("update.pub");
    fs::write(
        &pubkey_path,
        encode_hex(signing_key.verifying_key().as_bytes()),
    )
    .unwrap();

    let release_srv = MockReleaseServer::start(MockReleasePayload {
        feed_json: Vec::new(),
        feed_sig: Vec::new(),
        bundle_name: String::new(),
        bundle: Vec::new(),
    })
    .await;

    let cfg = UpdateClientConfig {
        update_url: release_srv.base_url.clone(),
        board: "rpi4".to_owned(),
        current_version: "0.2.0".to_owned(),
        slot: "A".to_owned(),
        pubkey_path: pubkey_path.clone(),
    };
    let srv = UpdateTestServer::start(paths.clone(), cfg, None).await;
    mark_online(&paths);

    // 1. Up-to-date feed (same version 0.2.0) -> available: None, no status.json written.
    let same_feed = UpdateFeed {
        version: "0.2.0".to_owned(),
        url: format!("{}/unused.mup", release_srv.base_url),
        size: 1024,
        sha256: "00".repeat(32),
        notes: String::new(),
        min_version: "0.1.0".to_owned(),
        released_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let same_feed_bytes = serde_json::to_vec(&same_feed).unwrap();
    let same_feed_sig = encode_hex(&signing_key.sign(&same_feed_bytes).to_bytes()).into_bytes();
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: same_feed_bytes,
            feed_sig: same_feed_sig,
            bundle_name: "unused.mup".to_owned(),
            bundle: Vec::new(),
        })
        .await;

    let r = srv
        .http
        .post(srv.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let st = srv
        .wait_for_status(Duration::from_secs(5), |s| {
            s.state == UpdateState::Idle && s.last_check_at.is_some()
        })
        .await;
    assert!(st.available.is_none());
    assert_eq!(st.message.as_deref(), Some("System is up to date"));
    assert!(!paths.update_dir().join("status.json").exists());

    // 2. Tampered feed signature -> state = Failed with signature error.
    let tampered_feed = UpdateFeed {
        version: "0.3.0".to_owned(),
        url: format!("{}/moldura-0.3.0-rpi4.mup", release_srv.base_url),
        size: 1024,
        sha256: "00".repeat(32),
        notes: "Tampered".to_owned(),
        min_version: "0.1.0".to_owned(),
        released_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let tampered_bytes = serde_json::to_vec(&tampered_feed).unwrap();
    let wrong_key = SigningKey::from_bytes(&[99u8; 32]);
    let bad_sig = encode_hex(&wrong_key.sign(&tampered_bytes).to_bytes()).into_bytes();
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: tampered_bytes,
            feed_sig: bad_sig,
            bundle_name: "moldura-0.3.0-rpi4.mup".to_owned(),
            bundle: Vec::new(),
        })
        .await;

    let r = srv
        .http
        .post(srv.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let st = srv
        .wait_for_status(Duration::from_secs(5), |s| s.state == UpdateState::Failed)
        .await;
    assert!(
        st.last_error.as_deref().unwrap_or("").contains("signature"),
        "expected signature error, got: {:?}",
        st.last_error
    );

    // 3. Valid feed, but downloaded bundle bytes do not match feed sha256 -> state = Failed.
    let good_mup = build_signed_mup(
        &signing_key,
        "0.3.0",
        "rpi4",
        "0.1.0",
        b"boot-0.3.0",
        b"rootfs-0.3.0",
        "v0.3.0",
    );
    let good_sha = encode_hex(&Sha256::digest(&good_mup));
    let mut corrupted_mup = good_mup.clone();
    corrupted_mup[0] ^= 0xFF;

    let corrupt_feed = UpdateFeed {
        version: "0.3.0".to_owned(),
        url: format!("{}/moldura-0.3.0-rpi4.mup", release_srv.base_url),
        size: good_mup.len() as u64,
        sha256: good_sha,
        notes: "v0.3.0".to_owned(),
        min_version: "0.1.0".to_owned(),
        released_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let corrupt_feed_bytes = serde_json::to_vec(&corrupt_feed).unwrap();
    let corrupt_feed_sig =
        encode_hex(&signing_key.sign(&corrupt_feed_bytes).to_bytes()).into_bytes();
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: corrupt_feed_bytes,
            feed_sig: corrupt_feed_sig,
            bundle_name: "moldura-0.3.0-rpi4.mup".to_owned(),
            bundle: corrupted_mup,
        })
        .await;

    let r = srv
        .http
        .post(srv.url("/api/update/check"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    srv.wait_for_status(Duration::from_secs(5), |s| {
        s.state == UpdateState::Idle && s.available.as_ref().is_some_and(|a| a.version == "0.3.0")
    })
    .await;

    let r = srv
        .http
        .post(srv.url("/api/update/install"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let st = srv
        .wait_for_status(Duration::from_secs(5), |s| s.state == UpdateState::Failed)
        .await;
    assert!(
        st.last_error.as_deref().unwrap_or("").contains("sha256"),
        "expected sha256 error, got: {:?}",
        st.last_error
    );
    assert!(!paths.tmp_dir().join("update-0.3.0.mup.part").exists());
    assert!(!paths
        .update_dir()
        .join("pending/moldura-0.3.0-rpi4.mup")
        .exists());

    // 4. Old RPi4 EEPROM rejected by `moldura-update`, and status.json failure is visible via API.
    let staged_mup = tmp.path().join("moldura-0.3.0-rpi4.mup");
    fs::write(&staged_mup, &good_mup).unwrap();
    let dt_old = tmp.path().join("dt-old");
    fs::create_dir_all(dt_old.join("chosen/bootloader")).unwrap();
    // 0x5f000000 = 2020-07-04 (< 2021-12-02 minimum)
    fs::write(
        dt_old.join("chosen/bootloader/build-timestamp"),
        [0x5f, 0x00, 0x00, 0x00],
    )
    .unwrap();

    // Put client in Installing state (simulating handoff to updater) before running moldura-update.
    fs::create_dir_all(paths.update_dir().join("downloaded")).unwrap();
    fs::write(
        paths.update_dir().join("downloaded/moldura-0.3.0-rpi4.mup"),
        &good_mup,
    )
    .unwrap();
    srv.client_handle.stage_pending_install().await.unwrap();

    let mut old_eeprom_cmd = Command::new("sh");
    old_eeprom_cmd
        .arg(overlay_path("usr/sbin/moldura-update"))
        .arg(paths.update_dir().join("pending/moldura-0.3.0-rpi4.mup"))
        .env("MOLDURA_DATA_DIR", &data_dir)
        .env("MOLDURA_RUN_DIR", &run_dir)
        .env("MOLDURA_UPDATE_PUBKEY", &pubkey_path)
        .env("MOLDURA_BOARD", "rpi4")
        .env("MOLDURA_VERSION", "0.2.0")
        .env("MOLDURA_DISK_LIB", tmp.path().join("no-disk-lib"))
        .env(
            "MOLDURA_SLOTS_LIB",
            overlay_path("usr/lib/moldura/slots.sh"),
        )
        .env("MOLDURA_DT_ROOT", &dt_old);
    if let Some(web_bin) = find_moldura_web_bin() {
        old_eeprom_cmd.env("MOLDURA_WEB_BIN", web_bin);
    } else {
        old_eeprom_cmd.env("MOLDURA_WEB_BIN", tmp.path().join("no-web-bin"));
    }
    let out = old_eeprom_cmd.output().expect("run moldura-update");
    assert!(!out.status.success(), "old EEPROM must be rejected");

    let eeprom_status = srv.get_status().await;
    assert_eq!(eeprom_status.state, UpdateState::Failed);
    assert!(eeprom_status
        .last_error
        .as_deref()
        .unwrap_or("")
        .contains("EEPROM"));
}

/// Rollback detection & background poller skip:
/// Failed trial boot returns to slot A (non-tryboot) -> `S90moldura-commit` records
/// `rolled-back-version` and writes `rolled_back` status -> `GET /api/update` surfaces
/// it -> `run_poller_step` skips re-downloading the rolled-back version `0.2.0` ->
/// newer release `0.3.0` IS downloaded by `run_poller_step`.
#[tokio::test]
async fn e2e_rollback_detection_and_poller_skips_rolled_back_version() {
    let tmp = TempDir::new().expect("create tempdir");
    let data_dir = tmp.path().join("data");
    let run_dir = tmp.path().join("run");
    let paths = MolduraPaths::new(data_dir.clone(), run_dir.clone());

    let signing_key = SigningKey::from_bytes(&[41u8; 32]);
    let pubkey_path = tmp.path().join("update.pub");
    fs::write(
        &pubkey_path,
        encode_hex(signing_key.verifying_key().as_bytes()),
    )
    .unwrap();

    let mup_020 = build_signed_mup(
        &signing_key,
        "0.2.0",
        "rpi4",
        "0.1.0",
        b"boot-0.2.0",
        b"rootfs-0.2.0",
        "Bad release",
    );
    let mup_020_sha = encode_hex(&Sha256::digest(&mup_020));

    let release_srv = MockReleaseServer::start(MockReleasePayload {
        feed_json: Vec::new(),
        feed_sig: Vec::new(),
        bundle_name: String::new(),
        bundle: Vec::new(),
    })
    .await;

    let feed_020 = UpdateFeed {
        version: "0.2.0".to_owned(),
        url: format!("{}/moldura-0.2.0-rpi4.mup", release_srv.base_url),
        size: mup_020.len() as u64,
        sha256: mup_020_sha,
        notes: "Bad release".to_owned(),
        min_version: "0.1.0".to_owned(),
        released_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    let feed_020_bytes = serde_json::to_vec(&feed_020).unwrap();
    let feed_020_sig = encode_hex(&signing_key.sign(&feed_020_bytes).to_bytes()).into_bytes();
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: feed_020_bytes,
            feed_sig: feed_020_sig,
            bundle_name: "moldura-0.2.0-rpi4.mup".to_owned(),
            bundle: mup_020,
        })
        .await;

    // Seed trial markers left behind by a failed tryboot of 0.2.0.
    fs::create_dir_all(paths.update_dir()).unwrap();
    fs::write(paths.update_dir().join("trial-version"), "0.2.0\n").unwrap();
    fs::write(paths.update_dir().join("trial-slot"), "B\n").unwrap();
    fs::write(paths.update_dir().join("pre-update-network"), "connected\n").unwrap();

    // Start slot A server (v0.1.0).
    let cfg = UpdateClientConfig {
        update_url: release_srv.base_url.clone(),
        board: "rpi4".to_owned(),
        current_version: "0.1.0".to_owned(),
        slot: "A".to_owned(),
        pubkey_path: pubkey_path.clone(),
    };
    let srv = UpdateTestServer::start(paths.clone(), cfg, None).await;
    mark_online(&paths);

    // Run S90moldura-commit on non-tryboot (MOLDURA_TRYBOOT=0) -> detects rollback.
    let commit_status = tokio::process::Command::new("sh")
        .arg(overlay_path("etc/init.d/S90moldura-commit"))
        .arg("start")
        .env("MOLDURA_DATA_DIR", &data_dir)
        .env("MOLDURA_RUN_DIR", &run_dir)
        .env("MOLDURA_DISK_LIB", tmp.path().join("no-disk-lib"))
        .env(
            "MOLDURA_SLOTS_LIB",
            overlay_path("usr/lib/moldura/slots.sh"),
        )
        .env("MOLDURA_TRYBOOT", "0")
        .env("MOLDURA_NO_REBOOT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .expect("run S90moldura-commit rollback");
    assert!(commit_status.success());

    let rb_status = srv
        .wait_for_status(Duration::from_secs(5), |st| {
            st.state == UpdateState::RolledBack
        })
        .await;
    assert_eq!(
        rb_status.last_error.as_deref(),
        Some("trial boot failed health check")
    );
    assert_eq!(
        fs::read_to_string(paths.update_dir().join("rolled-back-version"))
            .unwrap()
            .trim(),
        "0.2.0"
    );
    assert!(!paths.update_dir().join("trial-version").exists());

    // Background poller must skip auto-downloading the rolled-back version 0.2.0.
    let upload_sem = Semaphore::new(2);
    srv.client_handle
        .run_poller_step(&upload_sem, 2)
        .await
        .expect("poller step for rolled-back 0.2.0");
    assert_eq!(
        release_srv.bundle_hits.load(Ordering::SeqCst),
        0,
        "poller must not re-download rolled-back version 0.2.0"
    );
    assert!(!paths
        .update_dir()
        .join("downloaded/moldura-0.2.0-rpi4.mup")
        .exists());

    // Publish fixed release 0.3.0 -> poller MUST download it.
    let mup_030 = build_signed_mup(
        &signing_key,
        "0.3.0",
        "rpi4",
        "0.1.0",
        b"boot-0.3.0",
        b"rootfs-0.3.0",
        "Fixed release",
    );
    let mup_030_sha = encode_hex(&Sha256::digest(&mup_030));
    let feed_030 = UpdateFeed {
        version: "0.3.0".to_owned(),
        url: format!("{}/moldura-0.3.0-rpi4.mup", release_srv.base_url),
        size: mup_030.len() as u64,
        sha256: mup_030_sha,
        notes: "Fixed release".to_owned(),
        min_version: "0.1.0".to_owned(),
        released_at: "2026-01-02T00:00:00Z".to_owned(),
    };
    let feed_030_bytes = serde_json::to_vec(&feed_030).unwrap();
    let feed_030_sig = encode_hex(&signing_key.sign(&feed_030_bytes).to_bytes()).into_bytes();
    release_srv
        .set_payload(MockReleasePayload {
            feed_json: feed_030_bytes,
            feed_sig: feed_030_sig,
            bundle_name: "moldura-0.3.0-rpi4.mup".to_owned(),
            bundle: mup_030,
        })
        .await;

    srv.client_handle
        .run_poller_step(&upload_sem, 2)
        .await
        .expect("poller step for fixed 0.3.0");
    assert_eq!(release_srv.bundle_hits.load(Ordering::SeqCst), 1);
    assert!(paths
        .update_dir()
        .join("downloaded/moldura-0.3.0-rpi4.mup")
        .exists());
    let final_status = srv.get_status().await;
    assert_eq!(final_status.state, UpdateState::Downloaded);
    assert_eq!(final_status.available.unwrap().version, "0.3.0");
}
