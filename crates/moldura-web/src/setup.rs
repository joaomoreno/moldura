use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use moldura_core::storage::atomic_write;
use moldura_core::NetworkState;
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use crate::server::WebState;

pub fn router() -> Router<WebState> {
    Router::new()
        .route("/api/wifi", get(get_wifi).put(put_wifi))
        .route("/api/wifi/scan", get(get_wifi_scan))
        .route("/generate_204", get(captive_portal_probe))
        .route("/hotspot-detect.html", get(captive_portal_probe))
        .route("/connecttest.txt", get(captive_portal_probe))
        .route("/ncsi.txt", get(captive_portal_probe))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WifiSource {
    Boot,
    Data,
    None,
}

#[derive(Debug, Serialize)]
pub struct WifiStatusResponse {
    pub source: WifiSource,
    pub ssid: Option<String>,
    pub country: Option<String>,
    pub state: NetworkState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiScanEntry {
    pub ssid: String,
    pub signal: i32,
    pub secure: bool,
}

#[derive(Debug, Deserialize)]
pub struct PutWifiRequest {
    pub ssid: String,
    #[serde(default)]
    pub psk: String,
    pub country: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedWifiConf {
    ssid: String,
    country: Option<String>,
}

fn boot_wifi_conf_path() -> PathBuf {
    let boot_dir = std::env::var_os("MOLDURA_BOOT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/boot"));
    boot_dir.join("wifi.conf")
}

fn read_wifi_conf(path: &Path) -> Option<ParsedWifiConf> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_wifi_conf(&text)
}

fn parse_wifi_conf(text: &str) -> Option<ParsedWifiConf> {
    let mut ssid = None;
    let mut country = None;

    for (idx, raw_line) in text.lines().enumerate() {
        let mut line = raw_line;
        if idx == 0 {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        match key {
            "SSID" => {
                if !raw_val.is_empty() {
                    ssid = Some(raw_val.to_owned());
                }
            }
            "COUNTRY" => {
                let c = raw_val.trim();
                if !c.is_empty() {
                    country = Some(c.to_owned());
                }
            }
            _ => {}
        }
    }

    ssid.map(|ssid| ParsedWifiConf { ssid, country })
}

fn resolve_wifi_status(
    boot_conf: &Path,
    data_conf: &Path,
    state: NetworkState,
) -> WifiStatusResponse {
    if let Some(cfg) = read_wifi_conf(boot_conf) {
        return WifiStatusResponse {
            source: WifiSource::Boot,
            ssid: Some(cfg.ssid),
            country: cfg.country,
            state,
        };
    }

    if let Some(cfg) = read_wifi_conf(data_conf) {
        return WifiStatusResponse {
            source: WifiSource::Data,
            ssid: Some(cfg.ssid),
            country: cfg.country,
            state,
        };
    }

    WifiStatusResponse {
        source: WifiSource::None,
        ssid: None,
        country: None,
        state,
    }
}

async fn get_wifi(State(state): State<WebState>) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let resp = resolve_wifi_status(&boot_conf, &data_conf, net_status.state);
    (StatusCode::OK, Json(resp)).into_response()
}

async fn get_wifi_scan(State(state): State<WebState>) -> Response {
    let scan_path = state.paths.wifi_scan_file();
    let bytes = match tokio::fs::read(&scan_path).await {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (StatusCode::OK, Json(Vec::<WifiScanEntry>::new())).into_response();
        }
        Err(err) => {
            error!(path = %scan_path.display(), error = %err, "failed to read wifi scan file");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to read wifi scan results",
            );
        }
    };

    match serde_json::from_slice::<Vec<WifiScanEntry>>(&bytes) {
        Ok(entries) => (StatusCode::OK, Json(entries)).into_response(),
        Err(err) => {
            warn!(path = %scan_path.display(), error = %err, "corrupt wifi-scan.json; returning empty list");
            (StatusCode::OK, Json(Vec::<WifiScanEntry>::new())).into_response()
        }
    }
}

fn validate_wifi_request(req: &PutWifiRequest) -> Result<String, String> {
    if req.ssid.is_empty() || req.ssid.len() > 32 {
        return Err("SSID must be between 1 and 32 bytes".to_owned());
    }
    if req.ssid.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("SSID contains invalid control characters".to_owned());
    }

    if !req.psk.is_empty() {
        let is_hex_64 = req.psk.len() == 64 && req.psk.bytes().all(|b| b.is_ascii_hexdigit());
        let is_passphrase =
            (8..=63).contains(&req.psk.len()) && !req.psk.bytes().any(|b| b < 0x20 || b == 0x7f);
        if !is_hex_64 && !is_passphrase {
            return Err("PSK must be empty, 8-63 characters, or 64 hex digits".to_owned());
        }
    }

    let country = req.country.trim().to_ascii_uppercase();
    if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err("country must be a 2-letter ISO 3166 alpha-2 code".to_owned());
    }

    Ok(format!(
        "SSID={}\nPSK={}\nCOUNTRY={}\n",
        req.ssid, req.psk, country
    ))
}

async fn put_wifi(State(state): State<WebState>, Json(req): Json<PutWifiRequest>) -> Response {
    let content = match validate_wifi_request(&req) {
        Ok(content) => content,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    if let Err(err) = std::fs::create_dir_all(state.paths.tmp_dir()) {
        error!(error = %err, "failed to create tmp dir for wifi.conf");
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to prepare wifi config staging directory",
        );
    }

    if let Err(err) = atomic_write(
        &state.paths.tmp_dir(),
        &state.paths.wifi_conf_file(),
        content.as_bytes(),
    ) {
        error!(error = %err, "failed to write wifi.conf");
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to save wifi configuration",
        );
    }

    StatusCode::NO_CONTENT.into_response()
}

async fn captive_portal_probe(State(state): State<WebState>) -> Response {
    let net_status = state.storage.read_network_status();
    if net_status.state == NetworkState::SetupAp {
        Redirect::temporary("/").into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use moldura_core::{MolduraPaths, PhotoStorage};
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

    async fn read_json(resp: Response) -> serde_json::Value {
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn parse_wifi_conf_handles_bom_crlf_and_comments() {
        let raw = "\u{feff}# comment\r\nSSID=My Home WiFi\r\nPSK=secret123\r\nCOUNTRY= pt \r\n";
        let parsed = parse_wifi_conf(raw).unwrap();
        assert_eq!(parsed.ssid, "My Home WiFi");
        assert_eq!(parsed.country.as_deref(), Some("pt"));
    }

    #[test]
    fn boot_wifi_conf_overrides_data_wifi_conf() {
        let tmp = tempfile::tempdir().unwrap();
        let boot_conf = tmp.path().join("boot.conf");
        let data_conf = tmp.path().join("data.conf");

        std::fs::write(&data_conf, "SSID=DataNet\nPSK=password123\nCOUNTRY=US\n").unwrap();
        let res_data = resolve_wifi_status(&boot_conf, &data_conf, NetworkState::Connected);
        assert_eq!(res_data.source, WifiSource::Data);
        assert_eq!(res_data.ssid.as_deref(), Some("DataNet"));

        std::fs::write(&boot_conf, "SSID=BootNet\nPSK=password123\nCOUNTRY=GB\n").unwrap();
        let res_boot = resolve_wifi_status(&boot_conf, &data_conf, NetworkState::Connected);
        assert_eq!(res_boot.source, WifiSource::Boot);
        assert_eq!(res_boot.ssid.as_deref(), Some("BootNet"));
        assert_eq!(res_boot.country.as_deref(), Some("GB"));
    }

    #[tokio::test]
    async fn put_and_get_wifi_roundtrip_and_validation() {
        let app = TestApp::new();
        std::fs::write(
            app.state.paths.network_status_file(),
            r#"{"state":"setup_ap","interface":"wlan0","ssid":null,"ip":"192.168.4.1","hostname":"test-frame","ap":{"ssid":"Moldura-1234","password":"oak-sun-bay-fox-elm-dew-sky-gem"}}"#,
        )
        .unwrap();

        // Initially unconfigured (unless /boot/wifi.conf exists on host, which it won't in CI).
        let res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/wifi")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = read_json(res).await;
        assert_eq!(body["source"], "none");
        assert_eq!(body["state"], "setup_ap");

        // Invalid SSID (empty)
        let bad_ssid = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"","psk":"password123","country":"US"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ssid.status(), StatusCode::BAD_REQUEST);

        // Invalid PSK (too short)
        let bad_psk = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"Home","psk":"short","country":"US"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_psk.status(), StatusCode::BAD_REQUEST);

        // Invalid country
        let bad_country = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"Home","psk":"password123","country":"USA"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_country.status(), StatusCode::BAD_REQUEST);

        // Valid PUT
        let ok_put = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"HomeWiFi","psk":"supersecret","country":"pt"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_put.status(), StatusCode::NO_CONTENT);

        let written = std::fs::read_to_string(app.state.paths.wifi_conf_file()).unwrap();
        assert_eq!(written, "SSID=HomeWiFi\nPSK=supersecret\nCOUNTRY=PT\n");

        // GET /api/wifi now reflects saved data config and never leaks PSK
        let res_after = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/wifi")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_after.status(), StatusCode::OK);
        let body_after = read_json(res_after).await;
        assert_eq!(body_after["source"], "data");
        assert_eq!(body_after["ssid"], "HomeWiFi");
        assert_eq!(body_after["country"], "PT");
        assert!(body_after.get("psk").is_none());

        // Valid 64-hex PSK
        let hex_psk = "a".repeat(64);
        let ok_hex = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"ssid":"HexNet","psk":"{hex_psk}","country":"US"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_hex.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn wifi_scan_returns_empty_when_missing_or_parsed_entries() {
        let app = TestApp::new();

        let empty_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/wifi/scan")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty_res.status(), StatusCode::OK);
        let empty_json = read_json(empty_res).await;
        assert_eq!(empty_json, serde_json::json!([]));

        std::fs::write(
            app.state.paths.wifi_scan_file(),
            r#"[{"ssid":"Cafe","signal":-58,"secure":true},{"ssid":"Guest","signal":-72,"secure":false}]"#,
        )
        .unwrap();

        let populated_res = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/wifi/scan")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(populated_res.status(), StatusCode::OK);
        let populated_json = read_json(populated_res).await;
        assert_eq!(populated_json.as_array().unwrap().len(), 2);
        assert_eq!(populated_json[0]["ssid"], "Cafe");
        assert_eq!(populated_json[0]["signal"], -58);
        assert_eq!(populated_json[0]["secure"], true);
    }

    #[tokio::test]
    async fn captive_portal_probes_redirect_only_in_setup_ap_mode() {
        let app = TestApp::new();
        let probes = [
            "/generate_204",
            "/hotspot-detect.html",
            "/connecttest.txt",
            "/ncsi.txt",
        ];

        // Connected mode: probes return 404
        std::fs::write(
            app.state.paths.network_status_file(),
            r#"{"state":"connected","interface":"wlan0","ssid":"Home","ip":"192.168.1.10","hostname":"test-frame","ap":null}"#,
        )
        .unwrap();

        for probe in probes {
            let res = app
                .router()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri(probe)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::NOT_FOUND,
                "probe {probe} should 404 when connected"
            );
        }

        // setup_ap mode: probes redirect to /
        std::fs::write(
            app.state.paths.network_status_file(),
            r#"{"state":"setup_ap","interface":"wlan0","ssid":null,"ip":"192.168.4.1","hostname":"test-frame","ap":{"ssid":"Moldura-1234","password":"test-password"}}"#,
        )
        .unwrap();

        for probe in probes {
            let res = app
                .router()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .uri(probe)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::TEMPORARY_REDIRECT,
                "probe {probe} should redirect in setup_ap"
            );
            assert_eq!(res.headers().get(header::LOCATION).unwrap(), "/");
        }
    }
}
