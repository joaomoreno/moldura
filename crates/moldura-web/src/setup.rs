use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use moldura_core::storage::atomic_write;
use moldura_core::{NetworkState, NetworkStatus};
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use crate::server::WebState;

pub const MAX_WIFI_NETWORKS: usize = 32;

static WIFI_CONF_LOCK: Mutex<()> = Mutex::new(());

pub fn router() -> Router<WebState> {
    Router::new()
        .route("/api/wifi", get(get_wifi).put(put_wifi))
        .route(
            "/api/wifi/networks",
            post(post_wifi_network).delete(delete_wifi_network),
        )
        .route("/api/wifi/networks/order", put(put_wifi_networks_order))
        .route("/api/wifi/country", put(put_wifi_country))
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WifiNetworkSummary {
    pub ssid: String,
    pub source: WifiSource,
    pub has_psk: bool,
    pub connected: bool,
}

#[derive(Debug, Serialize)]
pub struct WifiStatusResponse {
    pub source: WifiSource,
    pub ssid: Option<String>,
    pub connected_ssid: Option<String>,
    pub country: Option<String>,
    pub state: NetworkState,
    pub networks: Vec<WifiNetworkSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiScanEntry {
    pub ssid: String,
    pub signal: i32,
    pub secure: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WifiNetworkInput {
    pub ssid: String,
    #[serde(default)]
    pub psk: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum PutWifiRequest {
    Multi {
        country: String,
        networks: Vec<WifiNetworkInput>,
    },
    Single {
        ssid: String,
        #[serde(default)]
        psk: String,
        country: String,
    },
}

#[derive(Debug, Deserialize)]
pub struct AddWifiNetworkRequest {
    pub ssid: String,
    #[serde(default)]
    pub psk: String,
    #[serde(default)]
    pub country: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteWifiNetworkQuery {
    pub ssid: String,
}

#[derive(Debug, Deserialize)]
pub struct ReorderWifiNetworksRequest {
    pub ssids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PutWifiCountryRequest {
    pub country: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WifiNetworkEntry {
    ssid: String,
    psk: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ParsedWifiConf {
    country: Option<String>,
    networks: Vec<WifiNetworkEntry>,
}

fn boot_wifi_conf_path() -> PathBuf {
    let boot_dir = std::env::var_os("MOLDURA_BOOT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/boot"));
    boot_dir.join("wifi.conf")
}

fn read_wifi_conf(path: &Path) -> ParsedWifiConf {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ParsedWifiConf::default();
    };
    parse_wifi_conf(&text)
}

fn flush_parsed_entry(
    networks: &mut Vec<WifiNetworkEntry>,
    current: &mut Option<WifiNetworkEntry>,
) {
    let Some(entry) = current.take() else {
        return;
    };
    if entry.ssid.is_empty() {
        return;
    }
    if let Some(existing) = networks.iter_mut().find(|n| n.ssid == entry.ssid) {
        existing.psk = entry.psk;
    } else {
        networks.push(entry);
    }
}

fn parse_wifi_conf(text: &str) -> ParsedWifiConf {
    let mut country = None;
    let mut networks = Vec::new();
    let mut current: Option<WifiNetworkEntry> = None;
    let mut pending_psk: Option<String> = None;

    for (idx, raw_line) in text.lines().enumerate() {
        let mut line = raw_line;
        if idx == 0 {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        line = line.strip_suffix('\r').unwrap_or(line);
        let lead = line.trim_start_matches([' ', '\t']);
        if lead.is_empty() || lead.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = lead.split_once('=') else {
            continue;
        };
        let key = raw_key.trim_end_matches([' ', '\t']);
        match key {
            "SSID" => {
                flush_parsed_entry(&mut networks, &mut current);
                if !raw_val.is_empty() {
                    let psk = pending_psk.take().unwrap_or_default();
                    current = Some(WifiNetworkEntry {
                        ssid: raw_val.to_owned(),
                        psk,
                    });
                } else {
                    pending_psk = None;
                }
            }
            "PSK" => {
                if let Some(entry) = current.as_mut() {
                    entry.psk = raw_val.to_owned();
                } else if networks.is_empty() {
                    pending_psk = Some(raw_val.to_owned());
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

    flush_parsed_entry(&mut networks, &mut current);

    ParsedWifiConf { country, networks }
}

fn format_wifi_conf(conf: &ParsedWifiConf) -> String {
    let mut out = String::new();
    if let Some(country) = &conf.country {
        out.push_str("COUNTRY=");
        out.push_str(country);
        out.push('\n');
    }
    for (idx, net) in conf.networks.iter().enumerate() {
        if idx > 0 || conf.country.is_some() {
            out.push('\n');
        }
        out.push_str("SSID=");
        out.push_str(&net.ssid);
        out.push('\n');
        out.push_str("PSK=");
        out.push_str(&net.psk);
        out.push('\n');
    }
    out
}

fn write_wifi_conf_file(
    tmp_dir: &Path,
    data_conf: &Path,
    conf: &ParsedWifiConf,
) -> Result<(), Response> {
    if let Err(err) = std::fs::create_dir_all(tmp_dir) {
        error!(error = %err, "failed to create tmp dir for wifi.conf");
        return Err(json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to prepare wifi config staging directory",
        ));
    }

    let content = format_wifi_conf(conf);
    if let Err(err) = atomic_write(tmp_dir, data_conf, content.as_bytes()) {
        error!(error = %err, "failed to write wifi.conf");
        return Err(json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to save wifi configuration",
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) =
            std::fs::set_permissions(data_conf, std::fs::Permissions::from_mode(0o600))
        {
            warn!(path = %data_conf.display(), error = %err, "failed to chmod 0600 wifi.conf");
        }
    }

    Ok(())
}

fn resolve_wifi_status(
    boot_conf: &Path,
    data_conf: &Path,
    net_status: &NetworkStatus,
) -> WifiStatusResponse {
    let boot = read_wifi_conf(boot_conf);
    let data = read_wifi_conf(data_conf);

    let connected_ssid = (net_status.state == NetworkState::Connected)
        .then_some(net_status.ssid.as_deref())
        .flatten()
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let country = boot.country.or(data.country);

    let mut seen = HashSet::new();
    let mut networks = Vec::with_capacity(boot.networks.len() + data.networks.len());

    for entry in &boot.networks {
        if seen.insert(entry.ssid.clone()) {
            let connected = connected_ssid.as_deref() == Some(entry.ssid.as_str());
            networks.push(WifiNetworkSummary {
                ssid: entry.ssid.clone(),
                source: WifiSource::Boot,
                has_psk: !entry.psk.is_empty(),
                connected,
            });
        }
    }

    for entry in &data.networks {
        if seen.insert(entry.ssid.clone()) {
            let connected = connected_ssid.as_deref() == Some(entry.ssid.as_str());
            networks.push(WifiNetworkSummary {
                ssid: entry.ssid.clone(),
                source: WifiSource::Data,
                has_psk: !entry.psk.is_empty(),
                connected,
            });
        }
    }

    let source = if !boot.networks.is_empty() {
        WifiSource::Boot
    } else if !data.networks.is_empty() {
        WifiSource::Data
    } else {
        WifiSource::None
    };

    let ssid = connected_ssid
        .clone()
        .or_else(|| networks.first().map(|n| n.ssid.clone()));

    WifiStatusResponse {
        source,
        ssid,
        connected_ssid,
        country,
        state: net_status.state,
        networks,
    }
}

fn validate_ssid(ssid: &str) -> Result<(), String> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("SSID must be between 1 and 32 bytes".to_owned());
    }
    if ssid.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("SSID contains invalid control characters".to_owned());
    }
    Ok(())
}

fn validate_psk(psk: &str) -> Result<(), String> {
    if psk.is_empty() {
        return Ok(());
    }
    let is_hex_64 = psk.len() == 64 && psk.bytes().all(|b| b.is_ascii_hexdigit());
    let is_passphrase =
        (8..=63).contains(&psk.len()) && !psk.bytes().any(|b| b < 0x20 || b == 0x7f);
    if !is_hex_64 && !is_passphrase {
        return Err("PSK must be empty, 8-63 characters, or 64 hex digits".to_owned());
    }
    Ok(())
}

fn validate_country(raw: &str) -> Result<String, String> {
    let country = raw.trim().to_ascii_uppercase();
    if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err("country must be a 2-letter ISO 3166 alpha-2 code".to_owned());
    }
    Ok(country)
}

fn validate_put_wifi_request(req: PutWifiRequest) -> Result<ParsedWifiConf, String> {
    match req {
        PutWifiRequest::Single { ssid, psk, country } => {
            validate_ssid(&ssid)?;
            validate_psk(&psk)?;
            let country = validate_country(&country)?;
            Ok(ParsedWifiConf {
                country: Some(country),
                networks: vec![WifiNetworkEntry { ssid, psk }],
            })
        }
        PutWifiRequest::Multi { country, networks } => {
            let country = validate_country(&country)?;
            if networks.len() > MAX_WIFI_NETWORKS {
                return Err(format!(
                    "At most {MAX_WIFI_NETWORKS} Wi-Fi networks are supported"
                ));
            }
            let mut seen = HashSet::with_capacity(networks.len());
            let mut entries = Vec::with_capacity(networks.len());
            for net in networks {
                validate_ssid(&net.ssid)?;
                validate_psk(&net.psk)?;
                if !seen.insert(net.ssid.clone()) {
                    return Err(format!("Duplicate SSID \"{}\"", net.ssid));
                }
                entries.push(WifiNetworkEntry {
                    ssid: net.ssid,
                    psk: net.psk,
                });
            }
            Ok(ParsedWifiConf {
                country: Some(country),
                networks: entries,
            })
        }
    }
}

fn apply_add_network(
    boot_conf: &Path,
    data_conf: &Path,
    tmp_dir: &Path,
    net_status: &NetworkStatus,
    req: AddWifiNetworkRequest,
) -> Response {
    if let Err(msg) = validate_ssid(&req.ssid) {
        return json_error(StatusCode::BAD_REQUEST, msg);
    }
    if let Err(msg) = validate_psk(&req.psk) {
        return json_error(StatusCode::BAD_REQUEST, msg);
    }

    let _guard = WIFI_CONF_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let boot = read_wifi_conf(boot_conf);
    let mut data = read_wifi_conf(data_conf);

    if boot.networks.iter().any(|n| n.ssid == req.ssid) {
        return json_error(
            StatusCode::CONFLICT,
            format!(
                "Network \"{}\" is defined in /boot/wifi.conf and cannot be modified here",
                req.ssid
            ),
        );
    }

    match req.country.as_deref().map(str::trim) {
        Some(c) if !c.is_empty() => match validate_country(c) {
            Ok(valid) => data.country = Some(valid),
            Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
        },
        _ => {
            if data.country.is_none() && boot.country.is_none() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "country must be a 2-letter ISO 3166 alpha-2 code",
                );
            }
        }
    }

    if let Some(existing) = data.networks.iter_mut().find(|n| n.ssid == req.ssid) {
        existing.psk = req.psk;
    } else {
        if data.networks.len() >= MAX_WIFI_NETWORKS {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("At most {MAX_WIFI_NETWORKS} Wi-Fi networks are supported"),
            );
        }
        data.networks.push(WifiNetworkEntry {
            ssid: req.ssid,
            psk: req.psk,
        });
    }

    if let Err(resp) = write_wifi_conf_file(tmp_dir, data_conf, &data) {
        return resp;
    }

    let resp = resolve_wifi_status(boot_conf, data_conf, net_status);
    (StatusCode::OK, Json(resp)).into_response()
}

fn apply_delete_network(
    boot_conf: &Path,
    data_conf: &Path,
    tmp_dir: &Path,
    net_status: &NetworkStatus,
    ssid: &str,
) -> Response {
    if ssid.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "ssid query parameter is required");
    }

    let _guard = WIFI_CONF_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let boot = read_wifi_conf(boot_conf);
    if boot.networks.iter().any(|n| n.ssid == ssid) {
        return json_error(
            StatusCode::CONFLICT,
            format!("Network \"{ssid}\" is defined in /boot/wifi.conf and cannot be removed here"),
        );
    }

    let mut data = read_wifi_conf(data_conf);
    let before = data.networks.len();
    data.networks.retain(|n| n.ssid != ssid);
    if data.networks.len() == before {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("Network \"{ssid}\" not found"),
        );
    }

    if let Err(resp) = write_wifi_conf_file(tmp_dir, data_conf, &data) {
        return resp;
    }

    let resp = resolve_wifi_status(boot_conf, data_conf, net_status);
    (StatusCode::OK, Json(resp)).into_response()
}

fn apply_reorder_networks(
    boot_conf: &Path,
    data_conf: &Path,
    tmp_dir: &Path,
    net_status: &NetworkStatus,
    ssids: Vec<String>,
) -> Response {
    let _guard = WIFI_CONF_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let boot = read_wifi_conf(boot_conf);
    let boot_ssids: HashSet<&str> = boot.networks.iter().map(|n| n.ssid.as_str()).collect();

    let mut data = read_wifi_conf(data_conf);
    let mut editable: HashMap<String, WifiNetworkEntry> = HashMap::new();
    let mut shadowed = Vec::new();
    for entry in data.networks.drain(..) {
        if boot_ssids.contains(entry.ssid.as_str()) {
            shadowed.push(entry);
        } else {
            editable.insert(entry.ssid.clone(), entry);
        }
    }

    if ssids.len() != editable.len() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "ssids must list every saved network exactly once",
        );
    }

    let mut reordered = Vec::with_capacity(editable.len() + shadowed.len());
    for ssid in ssids {
        let Some(entry) = editable.remove(&ssid) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("unknown or duplicate SSID \"{ssid}\" in order list"),
            );
        };
        reordered.push(entry);
    }
    reordered.extend(shadowed);
    data.networks = reordered;

    if let Err(resp) = write_wifi_conf_file(tmp_dir, data_conf, &data) {
        return resp;
    }

    let resp = resolve_wifi_status(boot_conf, data_conf, net_status);
    (StatusCode::OK, Json(resp)).into_response()
}

fn apply_update_country(
    boot_conf: &Path,
    data_conf: &Path,
    tmp_dir: &Path,
    net_status: &NetworkStatus,
    raw_country: &str,
) -> Response {
    let country = match validate_country(raw_country) {
        Ok(c) => c,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    let _guard = WIFI_CONF_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut data = read_wifi_conf(data_conf);
    data.country = Some(country);

    if let Err(resp) = write_wifi_conf_file(tmp_dir, data_conf, &data) {
        return resp;
    }

    let resp = resolve_wifi_status(boot_conf, data_conf, net_status);
    (StatusCode::OK, Json(resp)).into_response()
}

async fn get_wifi(State(state): State<WebState>) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let resp = resolve_wifi_status(&boot_conf, &data_conf, &net_status);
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

async fn put_wifi(State(state): State<WebState>, Json(req): Json<PutWifiRequest>) -> Response {
    let conf = match validate_put_wifi_request(req) {
        Ok(conf) => conf,
        Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
    };

    let _guard = WIFI_CONF_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(resp) =
        write_wifi_conf_file(&state.paths.tmp_dir(), &state.paths.wifi_conf_file(), &conf)
    {
        return resp;
    }

    StatusCode::NO_CONTENT.into_response()
}

async fn post_wifi_network(
    State(state): State<WebState>,
    Json(req): Json<AddWifiNetworkRequest>,
) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let tmp_dir = state.paths.tmp_dir();
    apply_add_network(&boot_conf, &data_conf, &tmp_dir, &net_status, req)
}

async fn delete_wifi_network(
    State(state): State<WebState>,
    Query(query): Query<DeleteWifiNetworkQuery>,
) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let tmp_dir = state.paths.tmp_dir();
    apply_delete_network(&boot_conf, &data_conf, &tmp_dir, &net_status, &query.ssid)
}

async fn put_wifi_networks_order(
    State(state): State<WebState>,
    Json(req): Json<ReorderWifiNetworksRequest>,
) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let tmp_dir = state.paths.tmp_dir();
    apply_reorder_networks(&boot_conf, &data_conf, &tmp_dir, &net_status, req.ssids)
}

async fn put_wifi_country(
    State(state): State<WebState>,
    Json(req): Json<PutWifiCountryRequest>,
) -> Response {
    let net_status = state.storage.read_network_status();
    let boot_conf = boot_wifi_conf_path();
    let data_conf = state.paths.wifi_conf_file();
    let tmp_dir = state.paths.tmp_dir();
    apply_update_country(&boot_conf, &data_conf, &tmp_dir, &net_status, &req.country)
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

    fn connected_status(ssid: Option<&str>) -> NetworkStatus {
        NetworkStatus {
            state: NetworkState::Connected,
            interface: Some("wlan0".to_owned()),
            ssid: ssid.map(ToOwned::to_owned),
            ip: Some("192.168.1.42".to_owned()),
            hostname: "test-frame".to_owned(),
            ap: None,
        }
    }

    #[test]
    fn parse_wifi_conf_handles_bom_crlf_comments_and_multiple_networks() {
        let raw = "\u{feff}# comment\r\nCOUNTRY= pt \r\n\r\nSSID=My Home WiFi\r\nPSK=secret123\r\n\r\nSSID=Parents=WiFi\r\nPSK=pass=word\r\n\r\nSSID=OpenGuest\r\n";
        let parsed = parse_wifi_conf(raw);
        assert_eq!(parsed.country.as_deref(), Some("pt"));
        assert_eq!(
            parsed.networks,
            vec![
                WifiNetworkEntry {
                    ssid: "My Home WiFi".to_owned(),
                    psk: "secret123".to_owned(),
                },
                WifiNetworkEntry {
                    ssid: "Parents=WiFi".to_owned(),
                    psk: "pass=word".to_owned(),
                },
                WifiNetworkEntry {
                    ssid: "OpenGuest".to_owned(),
                    psk: String::new(),
                },
            ]
        );
    }

    #[test]
    fn parse_wifi_conf_handles_legacy_psk_before_ssid_and_duplicate_dedup() {
        let legacy = "PSK=earlypass\nSSID=EarlyNet\nCOUNTRY=US\n";
        let parsed_legacy = parse_wifi_conf(legacy);
        assert_eq!(parsed_legacy.country.as_deref(), Some("US"));
        assert_eq!(
            parsed_legacy.networks,
            vec![WifiNetworkEntry {
                ssid: "EarlyNet".to_owned(),
                psk: "earlypass".to_owned(),
            }]
        );

        let dup = "SSID=Home\nPSK=oldpass1\nSSID=Office\nPSK=office123\nSSID=Home\nPSK=newpass1\n";
        let parsed_dup = parse_wifi_conf(dup);
        assert_eq!(
            parsed_dup.networks,
            vec![
                WifiNetworkEntry {
                    ssid: "Home".to_owned(),
                    psk: "newpass1".to_owned(),
                },
                WifiNetworkEntry {
                    ssid: "Office".to_owned(),
                    psk: "office123".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn boot_wifi_conf_merges_with_and_overrides_data_wifi_conf() {
        let tmp = tempfile::tempdir().unwrap();
        let boot_conf = tmp.path().join("boot.conf");
        let data_conf = tmp.path().join("data.conf");

        std::fs::write(
            &data_conf,
            "COUNTRY=US\nSSID=SharedNet\nPSK=datapass1\nSSID=DataOnly\nPSK=\n",
        )
        .unwrap();
        let res_data = resolve_wifi_status(&boot_conf, &data_conf, &connected_status(None));
        assert_eq!(res_data.source, WifiSource::Data);
        assert_eq!(res_data.ssid.as_deref(), Some("SharedNet"));
        assert_eq!(res_data.networks.len(), 2);
        assert!(res_data.networks[0].has_psk);
        assert!(!res_data.networks[1].has_psk);

        std::fs::write(
            &boot_conf,
            "COUNTRY=GB\nSSID=BootNet\nPSK=bootpass1\nSSID=SharedNet\nPSK=bootshared\n",
        )
        .unwrap();
        let res_boot =
            resolve_wifi_status(&boot_conf, &data_conf, &connected_status(Some("DataOnly")));
        assert_eq!(res_boot.source, WifiSource::Boot);
        assert_eq!(res_boot.ssid.as_deref(), Some("DataOnly"));
        assert_eq!(res_boot.connected_ssid.as_deref(), Some("DataOnly"));
        assert_eq!(res_boot.country.as_deref(), Some("GB"));
        assert_eq!(
            res_boot.networks,
            vec![
                WifiNetworkSummary {
                    ssid: "BootNet".to_owned(),
                    source: WifiSource::Boot,
                    has_psk: true,
                    connected: false,
                },
                WifiNetworkSummary {
                    ssid: "SharedNet".to_owned(),
                    source: WifiSource::Boot,
                    has_psk: true,
                    connected: false,
                },
                WifiNetworkSummary {
                    ssid: "DataOnly".to_owned(),
                    source: WifiSource::Data,
                    has_psk: false,
                    connected: true,
                },
            ]
        );
    }

    #[tokio::test]
    async fn boot_defined_networks_cannot_be_modified_or_removed_via_api() {
        let tmp = tempfile::tempdir().unwrap();
        let boot_conf = tmp.path().join("boot.conf");
        let data_conf = tmp.path().join("data.conf");
        let tmp_dir = tmp.path().join(".tmp");
        std::fs::write(&boot_conf, "COUNTRY=PT\nSSID=BootHome\nPSK=bootpass1\n").unwrap();

        let status = connected_status(Some("BootHome"));

        let conflict_add = apply_add_network(
            &boot_conf,
            &data_conf,
            &tmp_dir,
            &status,
            AddWifiNetworkRequest {
                ssid: "BootHome".to_owned(),
                psk: "newpass123".to_owned(),
                country: None,
            },
        );
        assert_eq!(conflict_add.status(), StatusCode::CONFLICT);

        let conflict_del =
            apply_delete_network(&boot_conf, &data_conf, &tmp_dir, &status, "BootHome");
        assert_eq!(conflict_del.status(), StatusCode::CONFLICT);

        // Adding a different network succeeds even without re-specifying country because boot sets it.
        let ok_add = apply_add_network(
            &boot_conf,
            &data_conf,
            &tmp_dir,
            &status,
            AddWifiNetworkRequest {
                ssid: "ParentsWiFi".to_owned(),
                psk: "parentspass".to_owned(),
                country: None,
            },
        );
        assert_eq!(ok_add.status(), StatusCode::OK);
        let body = read_json(ok_add).await;
        assert_eq!(body["networks"].as_array().unwrap().len(), 2);
        assert_eq!(body["networks"][0]["ssid"], "BootHome");
        assert_eq!(body["networks"][0]["source"], "boot");
        assert_eq!(body["networks"][1]["ssid"], "ParentsWiFi");
        assert_eq!(body["networks"][1]["source"], "data");
    }

    #[tokio::test]
    async fn put_and_get_wifi_roundtrip_and_validation() {
        let app = TestApp::new();
        std::fs::write(
            app.state.paths.network_status_file(),
            r#"{"state":"setup_ap","interface":"wlan0","ssid":null,"ip":"192.168.4.1","hostname":"test-frame","ap":{"ssid":"Moldura-1234","password":"oak-sun-bay-fox-elm-dew-sky-gem"}}"#,
        )
        .unwrap();

        // Initially unconfigured.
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
        assert_eq!(body["networks"], serde_json::json!([]));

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

        // Valid legacy single-network PUT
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
        assert_eq!(written, "COUNTRY=PT\n\nSSID=HomeWiFi\nPSK=supersecret\n");

        // GET /api/wifi reflects saved data config and never leaks PSK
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
        assert_eq!(body_after["networks"].as_array().unwrap().len(), 1);
        assert!(body_after["networks"][0].get("psk").is_none());
        assert_eq!(body_after["networks"][0]["has_psk"], true);

        // Valid multi-network PUT with 64-hex PSK and open network
        let hex_psk = "a".repeat(64);
        let ok_multi = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"country":"us","networks":[{{"ssid":"HexNet","psk":"{hex_psk}"}},{{"ssid":"GuestOpen","psk":""}}]}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_multi.status(), StatusCode::NO_CONTENT);

        let parsed = read_wifi_conf(&app.state.paths.wifi_conf_file());
        assert_eq!(parsed.country.as_deref(), Some("US"));
        assert_eq!(parsed.networks.len(), 2);
        assert_eq!(parsed.networks[0].ssid, "HexNet");
        assert_eq!(parsed.networks[1].ssid, "GuestOpen");
    }

    #[tokio::test]
    async fn multi_network_crud_reorder_and_country_endpoints() {
        let app = TestApp::new();
        std::fs::write(
            app.state.paths.network_status_file(),
            r#"{"state":"connected","interface":"wlan0","ssid":"Home/5G","ip":"192.168.1.50","hostname":"test-frame","ap":null}"#,
        )
        .unwrap();

        // Missing country on very first add -> 400
        let missing_country = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/wifi/networks")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"ssid":"Home/5G","psk":"password123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_country.status(), StatusCode::BAD_REQUEST);

        // Add first network (including slash in SSID to verify query-param delete works!)
        let add1 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/wifi/networks")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"Home/5G","psk":"password123","country":"us"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add1.status(), StatusCode::OK);
        let j1 = read_json(add1).await;
        assert_eq!(j1["country"], "US");
        assert_eq!(j1["connected_ssid"], "Home/5G");
        assert_eq!(j1["networks"][0]["ssid"], "Home/5G");
        assert_eq!(j1["networks"][0]["connected"], true);

        // Add second (open) and third networks without re-sending country
        let add2 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/wifi/networks")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"ssid":"ParentsWiFi","psk":""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add2.status(), StatusCode::OK);

        let add3 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/wifi/networks")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"ssid":"OfficeNet","psk":"officepass1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(add3.status(), StatusCode::OK);
        let j3 = read_json(add3).await;
        assert_eq!(j3["networks"].as_array().unwrap().len(), 3);
        assert_eq!(j3["networks"][1]["has_psk"], false);

        // Updating existing SSID updates its password in place without duplicating
        let update2 = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::POST)
                    .uri("/api/wifi/networks")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssid":"ParentsWiFi","psk":"newparentspass"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(update2.status(), StatusCode::OK);
        let j_upd = read_json(update2).await;
        assert_eq!(j_upd["networks"].as_array().unwrap().len(), 3);
        assert_eq!(j_upd["networks"][1]["ssid"], "ParentsWiFi");
        assert_eq!(j_upd["networks"][1]["has_psk"], true);

        // Reorder: invalid list (missing SSID) -> 400
        let bad_order = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi/networks/order")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"ssids":["OfficeNet","ParentsWiFi"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_order.status(), StatusCode::BAD_REQUEST);

        // Reorder: valid permutation
        let ok_order = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi/networks/order")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"ssids":["OfficeNet","Home/5G","ParentsWiFi"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_order.status(), StatusCode::OK);
        let j_ord = read_json(ok_order).await;
        assert_eq!(j_ord["networks"][0]["ssid"], "OfficeNet");
        assert_eq!(j_ord["networks"][1]["ssid"], "Home/5G");
        assert_eq!(j_ord["networks"][2]["ssid"], "ParentsWiFi");

        // Update country independently
        let ok_country = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::PUT)
                    .uri("/api/wifi/country")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"country":"pt"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_country.status(), StatusCode::OK);
        let j_ctry = read_json(ok_country).await;
        assert_eq!(j_ctry["country"], "PT");
        assert_eq!(j_ctry["networks"].as_array().unwrap().len(), 3);

        // Delete SSID containing '/' via percent-encoded query param
        let del_slash = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::DELETE)
                    .uri("/api/wifi/networks?ssid=Home%2F5G")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_slash.status(), StatusCode::OK);
        let j_del = read_json(del_slash).await;
        assert_eq!(j_del["networks"].as_array().unwrap().len(), 2);
        assert_eq!(j_del["networks"][0]["ssid"], "OfficeNet");
        assert_eq!(j_del["networks"][1]["ssid"], "ParentsWiFi");

        // Deleting missing SSID -> 404
        let del_missing = app
            .router()
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::DELETE)
                    .uri("/api/wifi/networks?ssid=NoSuchNet")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_missing.status(), StatusCode::NOT_FOUND);

        // Deleting remaining two networks keeps COUNTRY=PT in wifi.conf and reports source=none
        for name in ["OfficeNet", "ParentsWiFi"] {
            let del = app
                .router()
                .oneshot(
                    Request::builder()
                        .header("host", "localhost")
                        .method(Method::DELETE)
                        .uri(format!("/api/wifi/networks?ssid={name}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(del.status(), StatusCode::OK);
        }
        let final_get = app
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
        let j_final = read_json(final_get).await;
        assert_eq!(j_final["source"], "none");
        assert_eq!(j_final["country"], "PT");
        assert_eq!(j_final["networks"], serde_json::json!([]));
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
