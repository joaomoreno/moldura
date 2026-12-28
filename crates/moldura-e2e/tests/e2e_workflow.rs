use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use moldura_core::{
    AppConfig, DisplayInfo, MolduraPaths, PhotoStorage, SortOrder, StorageEvent, StorageWatcher,
};
use moldura_display::{AppState, RenderView};
use moldura_web::auth::AuthState;
use moldura_web::server::{build_router, build_router_with_auth, WebState};
use moxcms::{ColorProfile, Layout, TransformOptions};
use reqwest::header::{COOKIE, HOST};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

struct TestServer {
    _tmp: TempDir,
    paths: MolduraPaths,
    storage: Arc<PhotoStorage>,
    base_url: String,
    client: Client,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl TestServer {
    async fn start(pin: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().expect("create tempdir");
        let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
        let storage = Arc::new(PhotoStorage::new(paths.clone()));
        storage.ensure_dirs().expect("ensure dirs");

        // Write display.json (800x480) to MOLDURA_RUN_DIR before starting server.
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

        let state = WebState {
            storage: Arc::clone(&storage),
            writer_lock,
            paths: paths.clone(),
            upload_semaphore: Arc::new(Semaphore::new(2)),
            started_at: Instant::now(),
            hostname: "moldura-test".to_owned(),
        };

        let router = if let Some(pin_val) = pin {
            let auth = AuthState::new(&paths, "moldura-test", Some(pin_val));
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
        tokio::spawn(async move {
            let make_svc = router.into_make_service_with_connect_info::<SocketAddr>();
            let _ = axum::serve(listener, make_svc)
                .with_graceful_shutdown(async {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let client = Client::builder()
            .no_proxy()
            .build()
            .expect("build reqwest client");

        Self {
            _tmp: tmp,
            paths,
            storage,
            base_url,
            client,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

fn encode_rgb_jpeg(width: u32, height: u32, color: Rgb<u8>, quality: u8) -> Vec<u8> {
    let mut img = RgbImage::new(width, height);
    for px in img.pixels_mut() {
        *px = color;
    }
    let mut out = Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode_image(&img).expect("encode jpeg");
    out.into_inner()
}

fn encode_rgba_png(width: u32, height: u32, color: Rgba<u8>) -> Vec<u8> {
    let mut img = RgbaImage::new(width, height);
    for px in img.pixels_mut() {
        *px = color;
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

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

/// Minimal big-endian EXIF APP1 segment with Orientation tag (0x0112).
fn build_exif_orientation_app1(orientation: u16) -> Vec<u8> {
    let mut app1 = b"Exif\0\0".to_vec();
    // TIFF header: "MM", 42, IFD0 offset 8
    app1.extend_from_slice(b"MM");
    app1.extend_from_slice(&42u16.to_be_bytes());
    app1.extend_from_slice(&8u32.to_be_bytes());
    // IFD0: 1 entry
    app1.extend_from_slice(&1u16.to_be_bytes());
    // Tag 0x0112 (Orientation), Type 3 (SHORT), Count 1, Value
    app1.extend_from_slice(&0x0112u16.to_be_bytes());
    app1.extend_from_slice(&3u16.to_be_bytes());
    app1.extend_from_slice(&1u32.to_be_bytes());
    app1.extend_from_slice(&orientation.to_be_bytes());
    app1.extend_from_slice(&0u16.to_be_bytes());
    // Next IFD offset = 0
    app1.extend_from_slice(&0u32.to_be_bytes());
    app1
}

fn collect_jpeg_markers(jpeg: &[u8]) -> Vec<u8> {
    let mut markers = Vec::new();
    let mut i = 2; // skip SOI
    while i + 1 < jpeg.len() {
        if jpeg[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = jpeg[i + 1];
        if marker == 0xFF || marker == 0x00 {
            i += 1;
            continue;
        }
        markers.push(marker);
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if i + 3 >= jpeg.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        i += 2 + seg_len;
    }
    markers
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

async fn upload_multipart(
    client: &Client,
    url: &str,
    parts: &[(&str, Option<&str>, &[u8])],
) -> Value {
    let boundary = "moldura-e2e-boundary-12345";
    let body = build_multipart_body(boundary, parts);
    let resp = client
        .post(url)
        .header(HOST, "localhost")
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .expect("send multipart upload");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json::<Value>().await.expect("parse upload json")
}

fn wait_for_watcher_event(
    rx: &std::sync::mpsc::Receiver<StorageEvent>,
    target: StorageEvent,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(ev) if ev == target => return true,
            Ok(_) => continue,
            Err(_) => return false,
        }
    }
    false
}

#[tokio::test]
async fn e2e_upload_watch_serve_config_status_and_delete() {
    let srv = TestServer::start(None).await;
    let (_watcher, watch_rx) = StorageWatcher::start(&srv.paths).expect("start StorageWatcher");

    let display = srv
        .storage
        .read_display_info()
        .expect("display.json readable");
    let mut app_state = AppState::new(display, AppConfig::default());

    // 1. Build synthetic test fixtures:
    // - Large landscape JPEG (2400x1600) -> shrunk to 720x480
    let large_landscape = encode_rgb_jpeg(2400, 1600, Rgb([40, 120, 200]), 90);

    // - Portrait JPEG via EXIF Orientation 6 (1200x800 raw -> 800x1200 rotated -> 320x480 fit)
    let raw_for_exif = encode_rgb_jpeg(1200, 800, Rgb([200, 80, 40]), 90);
    let exif_app1 = build_exif_orientation_app1(6);
    let portrait_exif6 = inject_jpeg_segment(&raw_for_exif, 0xE1, &exif_app1);

    // - Small PNG (200x150) -> NOT upscaled (200x150)
    let small_png = encode_rgba_png(200, 150, Rgba([10, 200, 90, 255]));

    // - PNG with semi-transparent alpha (100x100, alpha=128) -> flattened onto black
    let alpha_png = encode_rgba_png(100, 100, Rgba([200, 100, 50, 128]));

    // - JPEG with Display P3 ICC profile -> converted to sRGB & metadata stripped
    let p3_profile = ColorProfile::new_display_p3();
    let p3_icc = p3_profile.encode().expect("encode Display P3 ICC");
    let base_p3 = encode_rgb_jpeg(120, 90, Rgb([200, 100, 50]), 95);
    let mut app2_icc = b"ICC_PROFILE\0\x01\x01".to_vec();
    app2_icc.extend_from_slice(&p3_icc);
    let p3_jpeg = inject_jpeg_segment(&base_p3, 0xE2, &app2_icc);

    // - Valid HEIC (1600x1200) -> decoded & shrunk to 640x480
    let heic_rgb = vec![90u8; 1600 * 1200 * 3];
    let valid_heic = heifer::encode_rgb8(
        1600,
        1200,
        &heic_rgb,
        &heifer::EncodeOptions::new()
            .with_quality(85)
            .with_speed(heifer::EncodeSpeed::Fastest),
    )
    .expect("encode heic");

    // - Fake MP4 -> rejected in errors[]
    let fake_mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom";

    let now_str = Utc::now().to_rfc3339();
    let batch_resp = upload_multipart(
        &srv.client,
        &srv.url("/api/photos"),
        &[
            ("client_now", None, now_str.as_bytes()),
            ("files[]", Some("landscape.jpg"), &large_landscape),
            ("files[]", Some("portrait_exif.jpg"), &portrait_exif6),
            ("files[]", Some("small.png"), &small_png),
            ("files[]", Some("alpha.png"), &alpha_png),
            ("files[]", Some("p3.jpg"), &p3_jpeg),
            ("files[]", Some("iphone.heic"), &valid_heic),
            ("files[]", Some("clip.mp4"), fake_mp4),
        ],
    )
    .await;

    let uploaded = batch_resp["uploaded"].as_array().expect("uploaded array");
    let errors = batch_resp["errors"].as_array().expect("errors array");
    assert_eq!(uploaded.len(), 6, "expected 6 valid photos uploaded");
    assert_eq!(errors.len(), 1, "expected MP4 rejected");
    for entry in uploaded {
        assert_eq!(entry["duplicate"], false);
    }

    // Verify dimensions of uploaded photos via API metadata and actual served JPEG bytes.
    let landscape_id = uploaded[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded[0]["width"], 720);
    assert_eq!(uploaded[0]["height"], 480);

    let portrait_id = uploaded[1]["id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded[1]["width"], 320);
    assert_eq!(uploaded[1]["height"], 480);

    let small_id = uploaded[2]["id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded[2]["width"], 200);
    assert_eq!(uploaded[2]["height"], 150);

    let alpha_id = uploaded[3]["id"].as_str().unwrap().to_owned();
    let p3_id = uploaded[4]["id"].as_str().unwrap().to_owned();
    let heic_id = uploaded[5]["id"].as_str().unwrap().to_owned();
    assert_eq!(uploaded[5]["width"], 640);
    assert_eq!(uploaded[5]["height"], 480);

    // Verify StorageWatcher observed PhotosChanged and update AppState.
    assert!(
        wait_for_watcher_event(
            &watch_rx,
            StorageEvent::PhotosChanged,
            Duration::from_secs(3)
        ),
        "StorageWatcher should report PhotosChanged"
    );
    let current_photos = srv
        .storage
        .list_photos(SortOrder::NewestFirst)
        .expect("list photos");
    assert_eq!(current_photos.len(), 6);
    app_state.set_photos(current_photos);
    assert!(matches!(
        app_state.render_view(),
        RenderView::Slideshow { .. }
    ));

    // 2. Verify served photos & thumbs: dimensions, EXIF/ICC stripping, alpha flatten, P3->sRGB.
    let landscape_resp = srv
        .client
        .get(srv.url(&format!("/photos/{landscape_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(landscape_resp.status(), StatusCode::OK);
    assert_eq!(
        landscape_resp.headers().get("cache-control").unwrap(),
        "public, max-age=31536000, immutable"
    );
    let landscape_bytes = landscape_resp.bytes().await.unwrap();
    let landscape_img = image::load_from_memory(&landscape_bytes).unwrap();
    assert_eq!(landscape_img.width(), 720);
    assert_eq!(landscape_img.height(), 480);

    let thumb_resp = srv
        .client
        .get(srv.url(&format!("/thumbs/{landscape_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(thumb_resp.status(), StatusCode::OK);
    let thumb_img = image::load_from_memory(&thumb_resp.bytes().await.unwrap()).unwrap();
    assert_eq!(thumb_img.width(), 320);
    assert_eq!(thumb_img.height(), 320);

    // Portrait EXIF 6: baked-in portrait dimensions, no APP1 marker.
    let portrait_bytes = srv
        .client
        .get(srv.url(&format!("/photos/{portrait_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let portrait_img = image::load_from_memory(&portrait_bytes).unwrap();
    assert_eq!(portrait_img.width(), 320);
    assert_eq!(portrait_img.height(), 480);
    assert!(!collect_jpeg_markers(&portrait_bytes).contains(&0xE1));

    // Small PNG: not upscaled.
    let small_bytes = srv
        .client
        .get(srv.url(&format!("/photos/{small_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let small_img = image::load_from_memory(&small_bytes).unwrap();
    assert_eq!(small_img.width(), 200);
    assert_eq!(small_img.height(), 150);

    // Alpha PNG: flattened over black (alpha 128/255 of [200, 100, 50] ~= [100, 50, 25]).
    let alpha_bytes = srv
        .client
        .get(srv.url(&format!("/photos/{alpha_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let alpha_rgb = image::load_from_memory(&alpha_bytes).unwrap().to_rgb8();
    let apx = alpha_rgb.get_pixel(50, 50);
    assert!((apx[0] as i16 - 100).abs() <= 6);
    assert!((apx[1] as i16 - 50).abs() <= 6);
    assert!((apx[2] as i16 - 25).abs() <= 6);

    // Display P3 JPEG: converted to sRGB and APP2 ICC marker stripped.
    let p3_bytes = srv
        .client
        .get(srv.url(&format!("/photos/{p3_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(!collect_jpeg_markers(&p3_bytes).contains(&0xE2));
    let srgb_profile = ColorProfile::new_srgb();
    let transform = p3_profile
        .create_transform_8bit(
            Layout::Rgb,
            &srgb_profile,
            Layout::Rgb,
            TransformOptions::default(),
        )
        .unwrap();
    let mut expected_srgb = [0u8; 3];
    transform
        .transform(&[200, 100, 50], &mut expected_srgb)
        .unwrap();
    let p3_rgb = image::load_from_memory(&p3_bytes).unwrap().to_rgb8();
    let ppx = p3_rgb.get_pixel(60, 45);
    for c in 0..3 {
        assert!(
            (ppx[c] as i16 - expected_srgb[c] as i16).abs() <= 6,
            "channel {c}: got {}, expected {}",
            ppx[c],
            expected_srgb[c]
        );
    }

    // HEIC photo: decoded & served as 640x480 baseline JPEG.
    let heic_bytes = srv
        .client
        .get(srv.url(&format!("/photos/{heic_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let heic_img = image::load_from_memory(&heic_bytes).unwrap();
    assert_eq!(heic_img.width(), 640);
    assert_eq!(heic_img.height(), 480);

    // 3. Re-upload the same landscape JPEG -> duplicate: true, count stays 6.
    let dup_resp = upload_multipart(
        &srv.client,
        &srv.url("/api/photos"),
        &[("files[]", Some("landscape_dup.jpg"), &large_landscape)],
    )
    .await;
    let dup_uploaded = dup_resp["uploaded"].as_array().unwrap();
    assert_eq!(dup_uploaded.len(), 1);
    assert_eq!(dup_uploaded[0]["duplicate"], true);
    assert_eq!(dup_uploaded[0]["id"], landscape_id);

    // 4. GET /api/photos?order=asc
    let list_resp: Vec<Value> = srv
        .client
        .get(srv.url("/api/photos?order=asc"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list_resp.len(), 6);

    // 5. PUT /api/config -> StorageWatcher observes ConfigChanged -> AppState updates.
    let new_cfg = serde_json::json!({
        "slideshow_interval_secs": 30,
        "sort_order": "shuffle",
        "brightness_pct": 75,
        "timezone": "America/New_York"
    });
    let put_cfg_resp = srv
        .client
        .put(srv.url("/api/config"))
        .header(HOST, "localhost")
        .json(&new_cfg)
        .send()
        .await
        .unwrap();
    assert_eq!(put_cfg_resp.status(), StatusCode::OK);
    let saved_cfg: AppConfig = put_cfg_resp.json().await.unwrap();
    assert_eq!(saved_cfg.slideshow_interval_secs, 30);
    assert_eq!(saved_cfg.brightness_pct, 75);

    assert!(
        wait_for_watcher_event(
            &watch_rx,
            StorageEvent::ConfigChanged,
            Duration::from_secs(3)
        ),
        "StorageWatcher should report ConfigChanged"
    );
    app_state.set_config(srv.storage.load_config().unwrap());

    // 6. GET /api/status
    let status_json: Value = srv
        .client
        .get(srv.url("/api/status"))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status_json["display_known"], true);
    assert_eq!(status_json["display"]["width"], 800);
    assert_eq!(status_json["display"]["height"], 480);
    assert_eq!(status_json["photo_count"], 6);
    assert_eq!(status_json["hostname"], "moldura-test");

    // 7. DELETE /api/photos/:id -> 204, watcher observes PhotosChanged, GET returns 404.
    let del_resp = srv
        .client
        .delete(srv.url(&format!("/api/photos/{landscape_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

    assert!(
        wait_for_watcher_event(
            &watch_rx,
            StorageEvent::PhotosChanged,
            Duration::from_secs(3)
        ),
        "StorageWatcher should report PhotosChanged after delete"
    );
    let after_del = srv.storage.list_photos(SortOrder::NewestFirst).unwrap();
    assert_eq!(after_del.len(), 5);
    app_state.set_photos(after_del);

    let gone_resp = srv
        .client
        .get(srv.url(&format!("/photos/{landscape_id}")))
        .header(HOST, "localhost")
        .send()
        .await
        .unwrap();
    assert_eq!(gone_resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn e2e_pin_auth_and_zip_export() {
    let srv = TestServer::start(Some("4242")).await;

    // Unauthenticated API access must be rejected with 401.
    let unauth = srv
        .client
        .get(srv.url("/api/photos"))
        .header(HOST, "moldura-test.local")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Wrong PIN -> 401.
    let bad_login = srv
        .client
        .post(srv.url("/api/session"))
        .header(HOST, "moldura-test.local")
        .json(&serde_json::json!({ "pin": "0000" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_login.status(), StatusCode::UNAUTHORIZED);

    // Correct PIN -> 204 + session cookie.
    let ok_login = srv
        .client
        .post(srv.url("/api/session"))
        .header(HOST, "moldura-test.local")
        .json(&serde_json::json!({ "pin": "4242" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_login.status(), StatusCode::NO_CONTENT);
    let set_cookie = ok_login
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .unwrap()
        .to_owned();
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

    // Upload a photo with session cookie.
    let img = encode_rgb_jpeg(640, 480, Rgb([12, 34, 56]), 88);
    let boundary = "pin-export-boundary";
    let body = build_multipart_body(boundary, &[("files[]", Some("pic.jpg"), &img)]);
    let upload_resp = srv
        .client
        .post(srv.url("/api/photos"))
        .header(HOST, "moldura-test.local")
        .header(COOKIE, &cookie_pair)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(upload_resp.status(), StatusCode::OK);
    let upload_json: Value = upload_resp.json().await.unwrap();
    assert_eq!(upload_json["uploaded"].as_array().unwrap().len(), 1);

    // Export ZIP with session cookie.
    let export_resp = srv
        .client
        .get(srv.url("/api/export.zip"))
        .header(HOST, "moldura-test.local")
        .header(COOKIE, &cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(export_resp.status(), StatusCode::OK);
    let zip_bytes = export_resp.bytes().await.unwrap();
    let archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).expect("valid ZIP archive");
    assert_eq!(archive.len(), 1);
}
