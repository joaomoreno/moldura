use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, Request, State};
use axum::http::header::{self, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use hmac::{Hmac, Mac};
use moldura_core::storage::atomic_write;
use moldura_core::MolduraPaths;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::warn;
use uuid::Uuid;

use crate::server::WebState;

pub const SESSION_COOKIE_NAME: &str = "moldura_session";
pub const SESSION_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60; // 2,592,000 s (30 days)
const MAX_FREE_FAILURES: u32 = 5;
const BASE_BACKOFF_SECS: u64 = 15;
const MAX_BACKOFF_SECS: u64 = 15 * 60;
const MAX_THROTTLE_ENTRIES: usize = 4096;

const CSP_HEADER_VALUE: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'";
const NOSNIFF_HEADER_VALUE: &str = "nosniff";
const REFERRER_POLICY_VALUE: &str = "no-referrer";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
struct ThrottleEntry {
    failures: u32,
    blocked_until: Option<Instant>,
}

/// Shared authentication, CSRF, host-allowlist, and rate-limit state.
#[derive(Clone)]
pub struct AuthState {
    pin_sha256: Option<[u8; 32]>,
    session_key: Arc<[u8; 32]>,
    hostname: String,
    throttle: Arc<Mutex<HashMap<IpAddr, ThrottleEntry>>>,
}

impl AuthState {
    /// Builds `AuthState` from `MOLDURA_ADMIN_PIN` and `<data>/.session-key`.
    pub fn from_env(paths: &MolduraPaths, hostname: &str) -> Self {
        let pin = std::env::var("MOLDURA_ADMIN_PIN")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        Self::new(paths, hostname, pin.as_deref())
    }

    /// Builds `AuthState` with an explicit optional PIN (useful for tests).
    pub fn new(paths: &MolduraPaths, hostname: &str, admin_pin: Option<&str>) -> Self {
        let pin_sha256 = admin_pin
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| Sha256::digest(p.as_bytes()).into());

        let session_key = Arc::new(if pin_sha256.is_some() {
            load_or_create_session_key(paths)
        } else {
            [0u8; 32]
        });
        let clean_hostname = hostname
            .trim()
            .trim_end_matches('.')
            .trim_end_matches(".local")
            .to_ascii_lowercase();

        Self {
            pin_sha256,
            session_key,
            hostname: if clean_hostname.is_empty() {
                "moldura".to_owned()
            } else {
                clean_hostname
            },
            throttle: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns `true` when `MOLDURA_ADMIN_PIN` is configured.
    pub fn pin_required(&self) -> bool {
        self.pin_sha256.is_some()
    }

    /// Returns `true` if `host` (without port) is on the DNS-rebinding allow-list.
    pub fn is_allowed_host(&self, host: &str) -> bool {
        if host.is_empty() {
            return false;
        }
        if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case(&self.hostname) {
            return true;
        }
        let local_name = format!("{}.local", self.hostname);
        if host.eq_ignore_ascii_case(&local_name) {
            return true;
        }
        host.parse::<IpAddr>().is_ok()
    }

    /// Verifies whether the request carries a valid, unexpired `moldura_session` cookie.
    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        let Some(pin_hash) = self.pin_sha256 else {
            return true;
        };
        let now = unix_now_secs();
        self.is_authenticated_at(headers, &pin_hash, now)
    }

    fn is_authenticated_at(&self, headers: &HeaderMap, pin_hash: &[u8; 32], now: u64) -> bool {
        let Some(token) = extract_session_cookie(headers) else {
            return false;
        };
        verify_session_token(&self.session_key, pin_hash, token, now)
    }

    fn issue_session_cookie(&self, now: u64) -> Option<String> {
        let pin_hash = self.pin_sha256?;
        let expiry = now.saturating_add(SESSION_MAX_AGE_SECS);
        let token = sign_session_token(&self.session_key, &pin_hash, now, expiry);
        Some(format!(
            "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_MAX_AGE_SECS}"
        ))
    }

    fn check_and_record_pin_attempt(
        &self,
        ip: IpAddr,
        submitted_pin: &str,
        now: Instant,
    ) -> PinAttemptOutcome {
        let Some(expected_hash) = self.pin_sha256 else {
            return PinAttemptOutcome::NoPinConfigured;
        };

        let mut guard = self.throttle.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > MAX_THROTTLE_ENTRIES {
            guard.retain(|_, entry| entry.blocked_until.is_some_and(|until| until > now));
        }

        if let Some(entry) = guard.get(&ip) {
            if let Some(until) = entry.blocked_until {
                if now < until {
                    let remaining = until.saturating_duration_since(now).as_secs().max(1);
                    return PinAttemptOutcome::Throttled {
                        retry_after_secs: remaining,
                    };
                }
            }
        }

        if constant_time_eq_sha256(submitted_pin.as_bytes(), &expected_hash) {
            guard.remove(&ip);
            return PinAttemptOutcome::Authenticated;
        }

        let entry = guard.entry(ip).or_insert(ThrottleEntry {
            failures: 0,
            blocked_until: None,
        });
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= MAX_FREE_FAILURES {
            let exp = (entry.failures - MAX_FREE_FAILURES).min(10);
            let backoff = (BASE_BACKOFF_SECS.saturating_mul(1u64 << exp)).min(MAX_BACKOFF_SECS);
            entry.blocked_until = Some(now + Duration::from_secs(backoff));
        }

        PinAttemptOutcome::InvalidPin
    }
}

enum PinAttemptOutcome {
    NoPinConfigured,
    Authenticated,
    InvalidPin,
    Throttled { retry_after_secs: u64 },
}

pub fn router() -> Router<WebState> {
    Router::new().route(
        "/api/session",
        get(get_session).post(post_session).delete(delete_session),
    )
}

type BoxedAuthFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>;
type AuthMiddlewareFn = fn(State<AuthState>, Request<Body>, Next) -> BoxedAuthFuture;
pub type AuthLayer =
    middleware::FromFnLayer<AuthMiddlewareFn, AuthState, (State<AuthState>, Request<Body>)>;

/// Returns the Axum middleware layer that enforces Host allow-list, CSRF Origin/Referer,
/// PIN authentication, and security headers on every response.
pub fn layer(auth: AuthState) -> AuthLayer {
    fn boxed_middleware(
        State(auth): State<AuthState>,
        req: Request<Body>,
        next: Next,
    ) -> BoxedAuthFuture {
        Box::pin(auth_middleware(auth, req, next))
    }
    middleware::from_fn_with_state(auth, boxed_middleware)
}

async fn auth_middleware(auth: AuthState, mut req: Request<Body>, next: Next) -> Response {
    req.extensions_mut().insert(auth.clone());

    let Some(req_host) = extract_request_host(&req) else {
        return with_security_headers(
            (
                StatusCode::MISDIRECTED_REQUEST,
                Json(ErrorBody::new("invalid host")),
            )
                .into_response(),
        );
    };

    if !auth.is_allowed_host(&req_host) {
        return with_security_headers(
            (
                StatusCode::MISDIRECTED_REQUEST,
                Json(ErrorBody::new("host not allowed")),
            )
                .into_response(),
        );
    }

    if is_state_changing_method(req.method()) {
        if let Err(resp) = check_csrf_headers(req.headers(), &req_host) {
            return with_security_headers(resp);
        }
    }

    if auth.pin_required()
        && is_protected_path(req.uri().path())
        && !auth.is_authenticated(req.headers())
    {
        return with_security_headers(
            (
                StatusCode::UNAUTHORIZED,
                Json(ErrorBody::new("authentication required")),
            )
                .into_response(),
        );
    }

    let response = next.run(req).await;
    with_security_headers(response)
}

#[derive(Debug, Serialize)]
struct SessionStatusResponse {
    pin_required: bool,
    authenticated: bool,
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    pin: String,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: &'static str,
}

impl ErrorBody {
    fn new(error: &'static str) -> Self {
        Self { error }
    }
}

fn resolve_auth(web_state: &WebState, ext: Option<Extension<AuthState>>) -> AuthState {
    match ext {
        Some(Extension(auth)) => auth,
        None => AuthState::from_env(&web_state.paths, &web_state.hostname),
    }
}

async fn get_session(
    State(web_state): State<WebState>,
    ext_auth: Option<Extension<AuthState>>,
    headers: HeaderMap,
) -> Response {
    let auth = resolve_auth(&web_state, ext_auth);
    let body = SessionStatusResponse {
        pin_required: auth.pin_required(),
        authenticated: auth.is_authenticated(&headers),
    };
    (StatusCode::OK, Json(body)).into_response()
}

async fn post_session(
    State(web_state): State<WebState>,
    ext_auth: Option<Extension<AuthState>>,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(payload): Json<LoginRequest>,
) -> Response {
    let auth = resolve_auth(&web_state, ext_auth);
    let client_ip = connect_info
        .map(|Extension(ci)| ci.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    match auth.check_and_record_pin_attempt(client_ip, &payload.pin, Instant::now()) {
        PinAttemptOutcome::NoPinConfigured => StatusCode::NO_CONTENT.into_response(),
        PinAttemptOutcome::Authenticated => {
            let mut headers = HeaderMap::new();
            if let Some(cookie) = auth.issue_session_cookie(unix_now_secs()) {
                if let Ok(val) = HeaderValue::from_str(&cookie) {
                    headers.insert(header::SET_COOKIE, val);
                }
            }
            (StatusCode::NO_CONTENT, headers).into_response()
        }
        PinAttemptOutcome::InvalidPin => (
            StatusCode::UNAUTHORIZED,
            Json(ErrorBody::new("invalid pin")),
        )
            .into_response(),
        PinAttemptOutcome::Throttled { retry_after_secs } => {
            let mut headers = HeaderMap::new();
            if let Ok(val) = HeaderValue::from_str(&retry_after_secs.to_string()) {
                headers.insert(header::RETRY_AFTER, val);
            }
            (
                StatusCode::TOO_MANY_REQUESTS,
                headers,
                Json(ErrorBody::new("too many failed attempts")),
            )
                .into_response()
        }
    }
}

async fn delete_session() -> Response {
    let mut headers = HeaderMap::new();
    let cleared = format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    if let Ok(val) = HeaderValue::from_str(&cleared) {
        headers.insert(header::SET_COOKIE, val);
    }
    (StatusCode::NO_CONTENT, headers).into_response()
}

fn is_state_changing_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    )
}

fn is_protected_path(path: &str) -> bool {
    if path == "/api/session" {
        return false;
    }
    path == "/api"
        || path.starts_with("/api/")
        || path.starts_with("/photos/")
        || path.starts_with("/thumbs/")
}

fn check_csrf_headers(headers: &HeaderMap, req_host: &str) -> Result<(), Response> {
    if let Some(origin_val) = headers.get(header::ORIGIN) {
        let Ok(origin_str) = origin_val.to_str() else {
            return Err(csrf_forbidden());
        };
        let Some(origin_host) = extract_url_host(origin_str) else {
            return Err(csrf_forbidden());
        };
        if !origin_host.eq_ignore_ascii_case(req_host) {
            return Err(csrf_forbidden());
        }
        return Ok(());
    }

    if let Some(referer_val) = headers.get(header::REFERER) {
        let Ok(referer_str) = referer_val.to_str() else {
            return Err(csrf_forbidden());
        };
        let Some(referer_host) = extract_url_host(referer_str) else {
            return Err(csrf_forbidden());
        };
        if !referer_host.eq_ignore_ascii_case(req_host) {
            return Err(csrf_forbidden());
        }
    }

    Ok(())
}

fn csrf_forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(ErrorBody::new("cross-origin request blocked")),
    )
        .into_response()
}

fn with_security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_HEADER_VALUE),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static(NOSNIFF_HEADER_VALUE),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static(REFERRER_POLICY_VALUE),
    );
    response
}

fn extract_request_host(req: &Request<Body>) -> Option<String> {
    if let Some(host_val) = req.headers().get(header::HOST) {
        let host_str = host_val.to_str().ok()?;
        return parse_host_header(host_str);
    }
    req.uri()
        .authority()
        .and_then(|auth| parse_host_header(auth.as_str()))
}

fn parse_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let end = rest.find(']')?;
        let ipv6 = &rest[..end];
        let after = &rest[end + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        return (!ipv6.is_empty()).then(|| ipv6.to_owned());
    }
    if let Some((host, port)) = trimmed.rsplit_once(':') {
        // Distinguish host:port from bare IPv6 (multiple colons).
        if !host.contains(':') && port.chars().all(|c| c.is_ascii_digit()) {
            return (!host.is_empty()).then(|| host.to_owned());
        }
    }
    Some(trimmed.to_owned())
}

fn extract_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let (_, after_scheme) = trimmed.split_once("://")?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    parse_host_header(authority)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let trimmed = pair.trim();
            if let Some((name, value)) = trimmed.split_once('=') {
                if name.trim() == SESSION_COOKIE_NAME {
                    return Some(value.trim());
                }
            }
        }
    }
    None
}

fn sign_session_token(key: &[u8; 32], pin_hash: &[u8; 32], issued_at: u64, expiry: u64) -> String {
    let pin_hex = hex_encode(pin_hash);
    let payload = format!("{issued_at}.{expiry}.{pin_hex}");
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    let sig = mac.finalize().into_bytes();
    format!("{issued_at}.{expiry}.{}", hex_encode(&sig))
}

fn verify_session_token(key: &[u8; 32], pin_hash: &[u8; 32], token: &str, now: u64) -> bool {
    let mut parts = token.split('.');
    let (Some(issued_str), Some(expiry_str), Some(sig_hex), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };

    let Ok(issued_at) = issued_str.parse::<u64>() else {
        return false;
    };
    let Ok(expiry) = expiry_str.parse::<u64>() else {
        return false;
    };
    if issued_at > expiry || now > expiry {
        return false;
    }

    let Some(sig_bytes) = hex_decode_32(sig_hex) else {
        return false;
    };

    let pin_hex = hex_encode(pin_hash);
    let payload = format!("{issued_at}.{expiry}.{pin_hex}");
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    mac.verify_slice(&sig_bytes).is_ok()
}

fn constant_time_eq_sha256(input: &[u8], expected_sha256: &[u8; 32]) -> bool {
    let actual: [u8; 32] = Sha256::digest(input).into();
    let mut diff = 0u8;
    for (a, b) in actual.iter().zip(expected_sha256.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn load_or_create_session_key(paths: &MolduraPaths) -> [u8; 32] {
    let key_path = paths.session_key_file();
    if let Ok(bytes) = std::fs::read(&key_path) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return key;
        }
    }

    let mut key = [0u8; 32];
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    key[..16].copy_from_slice(a.as_bytes());
    key[16..].copy_from_slice(b.as_bytes());

    if let Some(parent) = key_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::create_dir_all(paths.tmp_dir());

    if let Err(err) = atomic_write(&paths.tmp_dir(), &key_path, &key) {
        warn!(path = %key_path.display(), error = %err, "failed to persist session key; using ephemeral key");
        return key;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) =
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))
        {
            warn!(path = %key_path.display(), error = %err, "failed to chmod 0600 session key");
        }
    }

    key
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in hex.as_bytes().chunks_exact(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::to_bytes;
    use axum::http::{header, Method, Request, StatusCode};
    use moldura_core::PhotoStorage;
    use tempfile::TempDir;
    use tokio::sync::Semaphore;
    use tower::ServiceExt;

    use super::*;

    struct AuthTestEnv {
        _tmp: TempDir,
        paths: MolduraPaths,
        web_state: WebState,
    }

    impl AuthTestEnv {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
            let storage = Arc::new(PhotoStorage::new(paths.clone()));
            storage.ensure_dirs().unwrap();
            let writer_lock = Arc::new(storage.acquire_writer_lock().unwrap());
            storage.recover_and_cleanup(&writer_lock).unwrap();

            let web_state = WebState {
                storage,
                writer_lock,
                paths: paths.clone(),
                upload_semaphore: Arc::new(Semaphore::new(1)),
                started_at: Instant::now(),
                hostname: "moldura-test".to_owned(),
            };
            Self {
                _tmp: tmp,
                paths,
                web_state,
            }
        }

        fn app_with_pin(&self, pin: Option<&str>) -> Router {
            let auth = AuthState::new(&self.paths, "moldura-test", pin);
            crate::server::build_router_with_auth(self.web_state.clone(), auth)
        }
    }

    #[test]
    fn session_key_is_not_created_when_pin_disabled() {
        let env = AuthTestEnv::new();
        let auth = AuthState::new(&env.paths, "moldura-test", None);
        assert!(!auth.pin_required());
        assert!(
            !env.paths.session_key_file().exists(),
            ".session-key must not be written to /data when ADMIN_PIN is unset"
        );
    }

    #[test]
    fn session_key_is_created_with_0600_and_persists_across_restarts() {
        let env = AuthTestEnv::new();
        let auth1 = AuthState::new(&env.paths, "moldura-test", Some("1234"));
        let key_path = env.paths.session_key_file();
        assert!(key_path.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let cookie = auth1.issue_session_cookie(1_700_000_000).unwrap();
        let cookie_kv = cookie.split(';').next().unwrap().to_owned();

        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie_kv).unwrap());

        // Same PIN after restart -> still valid.
        let auth2 = AuthState::new(&env.paths, "moldura-test", Some("1234"));
        let pin_hash: [u8; 32] = Sha256::digest(b"1234").into();
        assert!(auth2.is_authenticated_at(&headers, &pin_hash, 1_700_000_100));

        // Expired token -> rejected.
        assert!(!auth2.is_authenticated_at(
            &headers,
            &pin_hash,
            1_700_000_000 + SESSION_MAX_AGE_SECS + 1
        ));

        // Rotated PIN -> invalidated.
        let auth3 = AuthState::new(&env.paths, "moldura-test", Some("9999"));
        let rotated_hash: [u8; 32] = Sha256::digest(b"9999").into();
        assert!(!auth3.is_authenticated_at(&headers, &rotated_hash, 1_700_000_100));
    }

    #[test]
    fn throttle_triggers_exponential_backoff_after_5_failures() {
        let env = AuthTestEnv::new();
        let auth = AuthState::new(&env.paths, "moldura-test", Some("2468"));
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50));
        let start = Instant::now();

        for i in 0..5 {
            let outcome =
                auth.check_and_record_pin_attempt(ip, "0000", start + Duration::from_secs(i));
            assert!(matches!(outcome, PinAttemptOutcome::InvalidPin));
        }

        // 6th attempt within 15s is throttled.
        let throttled =
            auth.check_and_record_pin_attempt(ip, "2468", start + Duration::from_secs(5));
        assert!(matches!(
            throttled,
            PinAttemptOutcome::Throttled { retry_after_secs } if retry_after_secs > 0
        ));

        // After 15s backoff expires, correct PIN succeeds and resets counter.
        let ok = auth.check_and_record_pin_attempt(ip, "2468", start + Duration::from_secs(20));
        assert!(matches!(ok, PinAttemptOutcome::Authenticated));
    }

    #[tokio::test]
    async fn pin_auth_protects_api_photos_and_thumbs_but_not_static_or_session() {
        let env = AuthTestEnv::new();
        let app = env.app_with_pin(Some("4321"));

        // Static UI is public and has security headers.
        let res_root = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "moldura-test.local")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_root.status(), StatusCode::OK);
        assert_eq!(
            res_root
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap(),
            CSP_HEADER_VALUE
        );
        assert_eq!(
            res_root
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            NOSNIFF_HEADER_VALUE
        );
        assert_eq!(
            res_root.headers().get("referrer-policy").unwrap(),
            REFERRER_POLICY_VALUE
        );

        // GET /api/session reports pin_required=true, authenticated=false.
        let res_session = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/session")
                    .header(header::HOST, "moldura-test.local")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_session.status(), StatusCode::OK);
        let session_json: serde_json::Value =
            serde_json::from_slice(&to_bytes(res_session.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(session_json["pin_required"], true);
        assert_eq!(session_json["authenticated"], false);

        // Unauthenticated API / thumbs / DELETE return 401.
        for (method, uri) in [
            (Method::GET, "/api/photos"),
            (Method::GET, "/thumbs/abcdef012345"),
            (Method::DELETE, "/api/photos/abcdef012345"),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header(header::HOST, "moldura-test.local")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        }

        // POST /api/session with valid PIN sets HttpOnly SameSite=Strict cookie.
        let res_login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/session")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"pin":"4321"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_login.status(), StatusCode::NO_CONTENT);
        let set_cookie = res_login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

        // Authenticated GET /api/photos succeeds.
        let res_photos = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/photos")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_photos.status(), StatusCode::OK);

        // DELETE /api/session clears cookie.
        let res_logout = app
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/session")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_logout.status(), StatusCode::NO_CONTENT);
        let logout_cookie = res_logout
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(logout_cookie.contains("Max-Age=0"));
    }

    #[tokio::test]
    async fn brute_force_http_returns_429() {
        let env = AuthTestEnv::new();
        let app = env.app_with_pin(Some("9876"));

        for _ in 0..5 {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/api/session")
                        .header(header::HOST, "192.168.4.1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(r#"{"pin":"0000"}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        }

        let res_429 = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/session")
                    .header(header::HOST, "192.168.4.1")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"pin":"9876"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_429.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(res_429.headers().contains_key(header::RETRY_AFTER));
    }

    #[tokio::test]
    async fn host_allowlist_and_csrf_enforced_without_pin() {
        let env = AuthTestEnv::new();
        let app = env.app_with_pin(None);

        // Foreign Host -> 421.
        let res_rebind = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/photos")
                    .header(header::HOST, "evil.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_rebind.status(), StatusCode::MISDIRECTED_REQUEST);
        assert!(res_rebind
            .headers()
            .contains_key(header::CONTENT_SECURITY_POLICY));

        // Allowed hosts: <hostname>.local, <hostname>, localhost, IP literals.
        for host in [
            "moldura-test.local:8080",
            "moldura-test",
            "localhost:8080",
            "192.168.4.1",
            "[::1]:8080",
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/photos")
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::OK,
                "host {host} should be allowed"
            );
        }

        // Cross-origin POST -> 403.
        let res_csrf = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::ORIGIN, "https://evil.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_csrf.status(), StatusCode::FORBIDDEN);

        // Cross-origin Referer without Origin -> 403.
        let res_referer = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/photos/abcdef012345")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::REFERER, "http://evil.example.com/attack.html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_referer.status(), StatusCode::FORBIDDEN);

        // Same-origin POST passes CSRF check (reaches handler, returns 400 for empty multipart).
        let res_same_origin = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/photos")
                    .header(header::HOST, "moldura-test.local")
                    .header(header::ORIGIN, "http://moldura-test.local")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(res_same_origin.status(), StatusCode::FORBIDDEN);
        assert_ne!(res_same_origin.status(), StatusCode::MISDIRECTED_REQUEST);
    }
}
