use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, NaiveTime, Utc};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use moldura_core::config::parse_hhmm;
use moldura_core::status::NetworkState;
use moldura_core::storage::atomic_write;
use moldura_core::{MolduraPaths, PhotoStorage};
use reqwest::header::RANGE;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{RwLock, Semaphore};
use tracing::{info, warn};
use uuid::Uuid;

pub const DEFAULT_UPDATE_URL: &str =
    "https://github.com/joaomoreno/moldura/releases/latest/download";
pub const DEFAULT_BOARD: &str = "rpi4";
pub const DEFAULT_PUBKEY_PATH: &str = "/etc/moldura/update.pub";
pub const DEFAULT_MOLDURA_CONF_PATH: &str = "/boot/moldura.conf";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Downloading,
    Downloaded,
    Verifying,
    Installing,
    Rebooting,
    Trial,
    Committed,
    RolledBack,
    Failed,
}

impl UpdateState {
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Downloading
                | Self::Verifying
                | Self::Installing
                | Self::Rebooting
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableUpdate {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatusResponse {
    pub current_version: String,
    pub slot: String,
    #[serde(default)]
    pub available: Option<AvailableUpdate>,
    #[serde(default)]
    pub state: UpdateState,
    #[serde(default)]
    pub progress_pct: u8,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// On-disk `/data/update/status.json` persisted by `moldura-web`, `moldura-update`, and `S90moldura-commit`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersistedUpdateStatus {
    #[serde(default)]
    pub state: UpdateState,
    #[serde(default)]
    pub progress_pct: u8,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub last_check_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub available: Option<AvailableUpdate>,
    #[serde(default)]
    pub available_url: Option<String>,
    #[serde(default)]
    pub available_sha256: Option<String>,
    #[serde(default)]
    pub downloaded_bundle: Option<String>,
    #[serde(default)]
    pub rolled_back_version: Option<String>,
}

/// Signed release feed (`<UPDATE_URL>/latest-<board>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFeed {
    pub version: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "default_min_version")]
    pub min_version: String,
    #[serde(default)]
    pub released_at: String,
}

fn default_min_version() -> String {
    "0.0.0".to_owned()
}

/// Signed manifest inside a `.mup` tar bundle (`manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub version: String,
    pub board: String,
    #[serde(default = "default_min_version")]
    pub min_version: String,
    pub boot_sha256: String,
    pub boot_size: u64,
    pub rootfs_sha256: String,
    pub rootfs_size: u64,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct UpdateClientConfig {
    pub update_url: String,
    pub board: String,
    pub current_version: String,
    pub slot: String,
    pub pubkey_path: PathBuf,
}

impl UpdateClientConfig {
    pub fn from_env() -> Self {
        let update_url = std::env::var("MOLDURA_UPDATE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| read_moldura_conf_key(Path::new(DEFAULT_MOLDURA_CONF_PATH), "UPDATE_URL"))
            .or_else(|| {
                option_env!("MOLDURA_DEFAULT_UPDATE_URL")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| DEFAULT_UPDATE_URL.to_owned());

        let board = std::env::var("MOLDURA_BOARD")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                option_env!("MOLDURA_BOARD")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| DEFAULT_BOARD.to_owned());

        let current_version = std::env::var("MOLDURA_VERSION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                option_env!("MOLDURA_VERSION")
                    .map(|s| s.trim().strip_prefix('v').unwrap_or(s.trim()))
                    .filter(|s| !s.is_empty() && SemVer::parse(s).is_ok())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let slot = std::env::var("MOLDURA_SLOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(detect_active_slot);

        let pubkey_path = std::env::var_os("MOLDURA_UPDATE_PUBKEY")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_PUBKEY_PATH));

        Self {
            update_url: update_url.trim_end_matches('/').to_owned(),
            board,
            current_version,
            slot,
            pubkey_path,
        }
    }
}

fn read_moldura_conf_key(conf_path: &Path, target_key: &str) -> Option<String> {
    let content = fs::read_to_string(conf_path).ok()?;
    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            if key.trim() == target_key {
                let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    return Some(cleaned.to_owned());
                }
            }
        }
    }
    None
}

fn detect_active_slot() -> String {
    if let Ok(cmdline) = fs::read_to_string("/proc/cmdline") {
        if cmdline.contains("000000000005") || cmdline.contains("moldura.slot=B") {
            return "B".to_owned();
        }
    }
    "A".to_owned()
}

/// Parsed semantic version `(major, minor, patch, optional pre-release)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
            Some((c, _)) => (c, None),
            None => (trimmed, None),
        };
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .with_context(|| format!("invalid version major in '{raw}'"))?;
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .with_context(|| format!("invalid version minor in '{raw}'"))?;
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .with_context(|| format!("invalid version patch in '{raw}'"))?;
        if parts.next().is_some() {
            bail!("unexpected extra version component in '{raw}'");
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Decodes a 32-byte Ed25519 public key from raw 32 bytes or 64-char hex text.
pub fn parse_verifying_key(bytes: &[u8]) -> Result<VerifyingKey> {
    let raw: [u8; 32] = if bytes.len() == 32 {
        bytes.try_into().expect("checked len")
    } else {
        let text = std::str::from_utf8(bytes)
            .context("public key is neither 32 raw bytes nor valid UTF-8 hex")?
            .trim();
        let decoded = decode_hex(text).context("decoding hex public key")?;
        decoded
            .try_into()
            .map_err(|_| anyhow::anyhow!("public key must be 32 bytes"))?
    };
    VerifyingKey::from_bytes(&raw).context("invalid Ed25519 public key")
}

/// Decodes a 64-byte Ed25519 signature from raw 64 bytes or 128-char hex text.
pub fn parse_signature(bytes: &[u8]) -> Result<Signature> {
    let raw: [u8; 64] = if bytes.len() == 64 {
        bytes.try_into().expect("checked len")
    } else {
        let text = std::str::from_utf8(bytes)
            .context("signature is neither 64 raw bytes nor valid UTF-8 hex")?
            .trim();
        let decoded = decode_hex(text).context("decoding hex signature")?;
        decoded
            .try_into()
            .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?
    };
    Ok(Signature::from_bytes(&raw))
}

pub fn verify_ed25519(pubkey_bytes: &[u8], message: &[u8], sig_bytes: &[u8]) -> Result<()> {
    let key = parse_verifying_key(pubkey_bytes)?;
    let sig = parse_signature(sig_bytes)?;
    key.verify(message, &sig)
        .context("Ed25519 signature verification failed")
}

fn decode_hex(s: &str) -> Result<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        bail!("hex string must have even length");
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("invalid hex byte: {b}"),
    }
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((encode_hex(&hasher.finalize()), total))
}

/// Validates and extracts metadata from a `.mup` tar bundle, verifying `manifest.sig`
/// with `pubkey_bytes` and checking SHA-256 + byte size of `boot.vfat` and `rootfs.squashfs`.
pub fn verify_bundle_file(
    bundle_path: &Path,
    pubkey_bytes: &[u8],
    expected_board: &str,
    current_version: &str,
    allow_same_or_older: bool,
) -> Result<BundleManifest> {
    let file = File::open(bundle_path)
        .with_context(|| format!("opening bundle {}", bundle_path.display()))?;
    let mut archive = tar::Archive::new(file);

    let mut manifest_bytes: Option<Vec<u8>> = None;
    let mut sig_bytes: Option<Vec<u8>> = None;
    let mut boot_hash: Option<(String, u64)> = None;
    let mut rootfs_hash: Option<(String, u64)> = None;

    for entry in archive.entries().context("reading tar entries")? {
        let mut entry = entry.context("reading tar entry")?;
        let path = entry
            .path()
            .context("reading tar entry path")?
            .to_string_lossy()
            .trim_start_matches("./")
            .to_owned();

        match path.as_str() {
            "manifest.json" => {
                let mut buf = Vec::new();
                entry.by_ref().take(1024 * 1024).read_to_end(&mut buf)?;
                manifest_bytes = Some(buf);
            }
            "manifest.sig" => {
                let mut buf = Vec::new();
                entry.by_ref().take(4096).read_to_end(&mut buf)?;
                sig_bytes = Some(buf);
            }
            "boot.vfat" => {
                boot_hash = Some(hash_reader(&mut entry)?);
            }
            "rootfs.squashfs" => {
                rootfs_hash = Some(hash_reader(&mut entry)?);
            }
            _ => {}
        }
    }

    let manifest_raw = manifest_bytes.context("bundle missing manifest.json")?;
    let sig_raw = sig_bytes.context("bundle missing manifest.sig")?;
    verify_ed25519(pubkey_bytes, &manifest_raw, &sig_raw)
        .context("bundle manifest signature invalid")?;

    let manifest: BundleManifest =
        serde_json::from_slice(&manifest_raw).context("parsing bundle manifest.json")?;

    if manifest.board != expected_board {
        bail!(
            "bundle board '{}' does not match device board '{}'",
            manifest.board,
            expected_board
        );
    }

    let current_sv = SemVer::parse(current_version)?;
    let target_sv = SemVer::parse(&manifest.version)?;
    let min_sv = SemVer::parse(&manifest.min_version)?;

    if current_sv < min_sv {
        bail!(
            "current version {} is below bundle min_version {}",
            current_version,
            manifest.min_version
        );
    }
    if !allow_same_or_older && target_sv <= current_sv {
        bail!(
            "bundle version {} is not newer than current version {}",
            manifest.version,
            current_version
        );
    }

    let (boot_sha, boot_sz) = boot_hash.context("bundle missing boot.vfat")?;
    if boot_sz != manifest.boot_size || !boot_sha.eq_ignore_ascii_case(&manifest.boot_sha256) {
        bail!("boot.vfat checksum or size mismatch");
    }

    let (rootfs_sha, rootfs_sz) = rootfs_hash.context("bundle missing rootfs.squashfs")?;
    if rootfs_sz != manifest.rootfs_size
        || !rootfs_sha.eq_ignore_ascii_case(&manifest.rootfs_sha256)
    {
        bail!("rootfs.squashfs checksum or size mismatch");
    }

    Ok(manifest)
}

fn hash_reader<R: Read>(reader: &mut R) -> Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((encode_hex(&hasher.finalize()), total))
}

#[derive(Debug, Clone)]
pub struct UpdateClient {
    paths: MolduraPaths,
    storage: Arc<PhotoStorage>,
    config: UpdateClientConfig,
    http: reqwest::Client,
    state: Arc<RwLock<PersistedUpdateStatus>>,
    op_lock: Arc<tokio::sync::Mutex<()>>,
}

static CLIENT_REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<UpdateClient>>>> = OnceLock::new();

impl UpdateClient {
    /// Returns a per-`data_dir` shared `UpdateClient` instance.
    pub fn for_paths(paths: &MolduraPaths, storage: Arc<PhotoStorage>) -> Arc<Self> {
        let registry = CLIENT_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()));
        let key = paths.data_dir().to_path_buf();
        let mut guard = registry.lock().expect("update client registry poisoned");
        if let Some(existing) = guard.get(&key) {
            return Arc::clone(existing);
        }
        let client = Arc::new(Self::with_config(
            paths.clone(),
            storage,
            UpdateClientConfig::from_env(),
        ));
        guard.insert(key, Arc::clone(&client));
        client
    }
    /// Registers a custom-configured `UpdateClient` for `paths.data_dir()` in the
    /// shared registry so `UpdateClient::for_paths` returns it.
    pub fn register_for_paths(
        paths: &MolduraPaths,
        storage: Arc<PhotoStorage>,
        config: UpdateClientConfig,
    ) -> Arc<Self> {
        let registry = CLIENT_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()));
        let key = paths.data_dir().to_path_buf();
        let client = Arc::new(Self::with_config(paths.clone(), storage, config));
        let mut guard = registry.lock().expect("update client registry poisoned");
        guard.insert(key, Arc::clone(&client));
        client
    }
}

#[cfg(test)]
pub fn register_test_client(
    paths: &MolduraPaths,
    storage: Arc<PhotoStorage>,
    config: UpdateClientConfig,
) -> Arc<UpdateClient> {
    UpdateClient::register_for_paths(paths, storage, config)
}

impl UpdateClient {
    pub fn new(paths: MolduraPaths) -> Self {
        let storage = Arc::new(PhotoStorage::new(paths.clone()));
        Self::with_config(paths, storage, UpdateClientConfig::from_env())
    }

    pub fn with_config(
        paths: MolduraPaths,
        storage: Arc<PhotoStorage>,
        config: UpdateClientConfig,
    ) -> Self {
        let user_agent = format!("moldura/{} ({})", config.current_version, config.board);
        let http = reqwest::Client::builder()
            .use_rustls_tls()
            .user_agent(user_agent)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let persisted = Self::load_persisted_status(&paths);
        Self {
            paths,
            storage,
            config,
            http,
            state: Arc::new(RwLock::new(persisted)),
            op_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn update_status_file(&self) -> PathBuf {
        self.paths.update_dir().join("status.json")
    }

    pub fn downloaded_dir(&self) -> PathBuf {
        self.paths.update_dir().join("downloaded")
    }

    pub fn pending_dir(&self) -> PathBuf {
        self.paths.update_dir().join("pending")
    }

    pub fn part_path(&self, version: &str) -> PathBuf {
        self.paths
            .tmp_dir()
            .join(format!("update-{version}.mup.part"))
    }

    pub fn downloaded_bundle_path(&self, version: &str) -> PathBuf {
        self.downloaded_dir()
            .join(format!("moldura-{version}-{}.mup", self.config.board))
    }

    fn load_persisted_status(paths: &MolduraPaths) -> PersistedUpdateStatus {
        let status_file = paths.update_dir().join("status.json");
        let mut status = fs::read(&status_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<PersistedUpdateStatus>(&b).ok())
            .unwrap_or_default();

        let rolled_back_marker = paths.update_dir().join("rolled-back-version");
        if let Ok(v) = fs::read_to_string(&rolled_back_marker) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                status.rolled_back_version = Some(trimmed.to_owned());
            }
        }
        status
    }

    fn save_persisted_status(&self, status: &PersistedUpdateStatus) -> Result<()> {
        let update_dir = self.paths.update_dir();
        fs::create_dir_all(&update_dir)?;
        fs::create_dir_all(self.paths.tmp_dir())?;
        let bytes = serde_json::to_vec_pretty(status)?;
        atomic_write(&self.paths.tmp_dir(), &self.update_status_file(), &bytes)?;
        Ok(())
    }

    /// Reads the latest status, refreshing from disk in case `moldura-update` or
    /// `S90moldura-commit` updated `status.json`.
    pub async fn status(&self) -> UpdateStatusResponse {
        let disk = Self::load_persisted_status(&self.paths);
        let mut guard = self.state.write().await;
        // Prefer disk state when an external privileged process (`moldura-update`
        // or `S90moldura-commit`) owns or transitioned the update lifecycle.
        let handed_off_to_updater = matches!(
            guard.state,
            UpdateState::Installing | UpdateState::Rebooting
        );
        if (handed_off_to_updater
            && matches!(
                disk.state,
                UpdateState::Installing
                    | UpdateState::Rebooting
                    | UpdateState::Trial
                    | UpdateState::Committed
                    | UpdateState::RolledBack
                    | UpdateState::Failed
            ))
            || (!guard.state.is_busy()
                && matches!(
                    disk.state,
                    UpdateState::Installing
                        | UpdateState::Rebooting
                        | UpdateState::Trial
                        | UpdateState::Committed
                        | UpdateState::RolledBack
                ))
        {
            *guard = disk;
        } else if guard.rolled_back_version.is_none() && disk.rolled_back_version.is_some() {
            guard.rolled_back_version = disk.rolled_back_version;
        }

        UpdateStatusResponse {
            current_version: self.config.current_version.clone(),
            slot: self.config.slot.clone(),
            available: guard.available.clone(),
            state: guard.state,
            progress_pct: guard.progress_pct,
            message: guard.message.clone(),
            last_check_at: guard.last_check_at.clone(),
            last_error: guard.last_error.clone(),
        }
    }

    fn is_persistent_state(state: UpdateState) -> bool {
        matches!(
            state,
            UpdateState::Downloaded
                | UpdateState::Installing
                | UpdateState::Rebooting
                | UpdateState::Trial
                | UpdateState::Committed
                | UpdateState::RolledBack
        )
    }

    async fn update_and_persist<F>(&self, f: F) -> Result<()>
    where
        F: FnOnce(&mut PersistedUpdateStatus),
    {
        let mut guard = self.state.write().await;
        f(&mut guard);
        if Self::is_persistent_state(guard.state) {
            self.save_persisted_status(&guard)?;
        }
        Ok(())
    }

    pub fn preconditions_for_online_check(&self) -> Result<()> {
        if !self.paths.time_synced_marker().exists() {
            bail!("clock not synced yet");
        }
        let net = self.storage.read_network_status();
        if net.state != NetworkState::Connected {
            bail!("network is not connected ({:?})", net.state);
        }
        Ok(())
    }

    /// Checks `<update_url>/latest-<board>.json` + `.sig`, verifies signature & version.
    pub async fn check_for_update(&self) -> Result<Option<UpdateFeed>> {
        let _op = self.op_lock.lock().await;
        self.preconditions_for_online_check()?;

        self.update_and_persist(|s| {
            s.state = UpdateState::Checking;
            s.last_error = None;
            s.message = Some("Checking for updates…".to_owned());
        })
        .await?;

        let res = self.check_inner().await;
        match res {
            Ok(maybe_feed) => {
                let now = Utc::now().to_rfc3339();
                self.update_and_persist(|s| {
                    s.last_check_at = Some(now);
                    if let Some(feed) = &maybe_feed {
                        s.available = Some(AvailableUpdate {
                            version: feed.version.clone(),
                            notes: feed.notes.clone(),
                            size: feed.size,
                        });
                        s.available_url = Some(feed.url.clone());
                        s.available_sha256 = Some(feed.sha256.clone());
                        s.state = UpdateState::Idle;
                        s.message = Some(format!("Update v{} available", feed.version));
                    } else {
                        s.available = None;
                        s.available_url = None;
                        s.available_sha256 = None;
                        s.state = UpdateState::Idle;
                        s.message = Some("System is up to date".to_owned());
                    }
                    s.last_error = None;
                })
                .await?;
                Ok(maybe_feed)
            }
            Err(err) => {
                let msg = format!("{err:#}");
                let _ = self
                    .update_and_persist(|s| {
                        s.state = UpdateState::Failed;
                        s.last_error = Some(msg.clone());
                        s.message = Some("Update check failed".to_owned());
                    })
                    .await;
                Err(err)
            }
        }
    }

    async fn check_inner(&self) -> Result<Option<UpdateFeed>> {
        let feed_name = format!("latest-{}.json", self.config.board);
        let sig_name = format!("{feed_name}.sig");
        let feed_url = format!("{}/{feed_name}", self.config.update_url);
        let sig_url = format!("{}/{sig_name}", self.config.update_url);

        let feed_bytes = self
            .http
            .get(&feed_url)
            .send()
            .await
            .with_context(|| format!("fetching {feed_name}"))?
            .error_for_status()
            .with_context(|| format!("{feed_name} HTTP error"))?
            .bytes()
            .await
            .with_context(|| format!("reading {feed_name} body"))?;

        let sig_bytes = self
            .http
            .get(&sig_url)
            .send()
            .await
            .with_context(|| format!("fetching {sig_name}"))?
            .error_for_status()
            .with_context(|| format!("{sig_name} HTTP error"))?
            .bytes()
            .await
            .with_context(|| format!("reading {sig_name} body"))?;

        let pubkey_bytes = fs::read(&self.config.pubkey_path)
            .with_context(|| format!("reading public key {}", self.config.pubkey_path.display()))?;
        verify_ed25519(&pubkey_bytes, &feed_bytes, &sig_bytes)
            .with_context(|| format!("verifying {feed_name} signature"))?;

        let feed: UpdateFeed =
            serde_json::from_slice(&feed_bytes).with_context(|| format!("parsing {feed_name}"))?;
        let current_sv = SemVer::parse(&self.config.current_version)?;
        let target_sv = SemVer::parse(&feed.version)?;
        let min_sv = SemVer::parse(&feed.min_version)?;

        if target_sv <= current_sv || current_sv < min_sv {
            return Ok(None);
        }

        Ok(Some(feed))
    }

    /// Downloads an available update with HTTP `Range` resume into `<data>/.tmp/update-<version>.mup.part`,
    /// verifies sha256 + Ed25519 bundle signature, and moves to `<data>/update/downloaded/`.
    pub async fn download_available(&self) -> Result<PathBuf> {
        let _op = self.op_lock.lock().await;
        let (version, url, expected_size, expected_sha) = {
            let guard = self.state.read().await;
            let avail = guard
                .available
                .as_ref()
                .context("no available update to download")?;
            let url = guard
                .available_url
                .clone()
                .context("missing update download URL")?;
            let sha = guard.available_sha256.clone().unwrap_or_default();
            (avail.version.clone(), url, avail.size, sha)
        };

        if expected_size > 0 && !self.storage.has_space_for(expected_size)? {
            let msg = "not enough free space for update".to_owned();
            let _ = self
                .update_and_persist(|s| {
                    s.state = UpdateState::Failed;
                    s.last_error = Some(msg.clone());
                    s.message = Some(msg);
                })
                .await;
            bail!("not enough free space for update");
        }

        let res = self
            .download_inner(&version, &url, expected_size, &expected_sha)
            .await;
        match res {
            Ok(dest) => {
                self.update_and_persist(|s| {
                    s.state = UpdateState::Downloaded;
                    s.progress_pct = 100;
                    s.downloaded_bundle = Some(dest.to_string_lossy().into_owned());
                    s.last_error = None;
                    s.message = Some(format!("Update v{version} ready to install"));
                })
                .await?;
                Ok(dest)
            }
            Err(err) => {
                let msg = format!("{err:#}");
                let _ = self
                    .update_and_persist(|s| {
                        s.state = UpdateState::Failed;
                        s.last_error = Some(msg.clone());
                        s.message = Some("Update download failed".to_owned());
                    })
                    .await;
                Err(err)
            }
        }
    }

    async fn download_inner(
        &self,
        version: &str,
        url: &str,
        expected_size: u64,
        expected_sha: &str,
    ) -> Result<PathBuf> {
        fs::create_dir_all(self.paths.tmp_dir())?;
        fs::create_dir_all(self.downloaded_dir())?;

        let part = self.part_path(version);
        let mut existing_len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if expected_size > 0 && existing_len > expected_size {
            let _ = fs::remove_file(&part);
            existing_len = 0;
        }

        if expected_size == 0 || existing_len < expected_size {
            self.update_and_persist(|s| {
                s.state = UpdateState::Downloading;
                s.progress_pct = if expected_size > 0 {
                    ((existing_len.saturating_mul(100)) / expected_size).min(99) as u8
                } else {
                    0
                };
                s.last_error = None;
                s.message = Some(format!("Downloading v{version}…"));
            })
            .await?;

            let mut req = self.http.get(url);
            if existing_len > 0 {
                req = req.header(RANGE, format!("bytes={existing_len}-"));
            }

            let mut resp = req.send().await.context("requesting update bundle")?;
            if resp.status() == StatusCode::RANGE_NOT_SATISFIABLE {
                let _ = fs::remove_file(&part);
                existing_len = 0;
                resp = self
                    .http
                    .get(url)
                    .send()
                    .await
                    .context("retrying update bundle from byte 0")?;
            }

            let status = resp.status();
            if !status.is_success() {
                bail!("update bundle download returned HTTP {status}");
            }

            let append = status == StatusCode::PARTIAL_CONTENT && existing_len > 0;
            let mut file = if append {
                let mut f = OpenOptions::new().create(true).append(true).open(&part)?;
                f.seek(SeekFrom::End(0))?;
                f
            } else {
                existing_len = 0;
                File::create(&part)?
            };

            let total_size = if expected_size > 0 {
                expected_size
            } else {
                resp.content_length()
                    .map(|cl| existing_len + cl)
                    .unwrap_or(0)
            };

            let mut downloaded = existing_len;
            let mut last_reported_pct = 255u8;

            while let Some(chunk) = resp.chunk().await.context("reading bundle stream")? {
                file.write_all(&chunk)?;
                downloaded += chunk.len() as u64;
                if total_size > 0 {
                    let pct = ((downloaded.saturating_mul(100)) / total_size).min(99) as u8;
                    if pct != last_reported_pct {
                        last_reported_pct = pct;
                        let mut guard = self.state.write().await;
                        guard.progress_pct = pct;
                    }
                }
            }
            file.flush()?;
            file.sync_all()?;
        }

        self.update_and_persist(|s| {
            s.state = UpdateState::Verifying;
            s.progress_pct = 99;
            s.message = Some("Verifying update bundle…".to_owned());
        })
        .await?;

        if !expected_sha.is_empty() {
            let (actual_sha, _) = sha256_file(&part)?;
            if !actual_sha.eq_ignore_ascii_case(expected_sha) {
                let _ = fs::remove_file(&part);
                bail!("downloaded bundle sha256 mismatch");
            }
        }

        let pubkey_bytes = fs::read(&self.config.pubkey_path)
            .with_context(|| format!("reading public key {}", self.config.pubkey_path.display()))?;
        verify_bundle_file(
            &part,
            &pubkey_bytes,
            &self.config.board,
            &self.config.current_version,
            false,
        )?;

        let dest = self.downloaded_bundle_path(version);
        fs::rename(&part, &dest)?;
        if let Ok(dir) = File::open(self.downloaded_dir()) {
            let _ = dir.sync_all();
        }
        Ok(dest)
    }

    /// Verifies a manually uploaded `.mup` file (staged in RAM `/tmp` or `<data>/.tmp/`),
    /// atomically commits it into `downloaded/`, and sets state to `Downloaded` so the user
    /// can trigger install.
    pub async fn accept_manual_bundle(&self, tmp_bundle_path: &Path) -> Result<BundleManifest> {
        let _op = self.op_lock.lock().await;
        let pubkey_bytes = fs::read(&self.config.pubkey_path)
            .with_context(|| format!("reading public key {}", self.config.pubkey_path.display()))?;
        let manifest = verify_bundle_file(
            tmp_bundle_path,
            &pubkey_bytes,
            &self.config.board,
            &self.config.current_version,
            true,
        )?;

        fs::create_dir_all(self.downloaded_dir())?;
        let dest = self.downloaded_bundle_path(&manifest.version);
        self.commit_verified_bundle(tmp_bundle_path, &dest)?;

        let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        self.update_and_persist(|s| {
            s.available = Some(AvailableUpdate {
                version: manifest.version.clone(),
                notes: manifest.notes.clone(),
                size,
            });
            s.state = UpdateState::Downloaded;
            s.progress_pct = 100;
            s.downloaded_bundle = Some(dest.to_string_lossy().into_owned());
            s.last_error = None;
            s.message = Some(format!(
                "Uploaded v{} verified and ready to install",
                manifest.version
            ));
        })
        .await?;

        Ok(manifest)
    }

    /// Moves `src` to `dest` on `/data/update/downloaded/`, handling both same-filesystem
    /// rename and cross-device (`tmpfs` -> `ext4`) atomic staged copy + fsync.
    fn commit_verified_bundle(&self, src: &Path, dest: &Path) -> Result<()> {
        match fs::rename(src, dest) {
            Ok(()) => {
                if let Ok(file) = File::open(dest) {
                    file.sync_all()?;
                }
                if let Ok(dir) = File::open(self.downloaded_dir()) {
                    dir.sync_all()?;
                }
                Ok(())
            }
            Err(err) if is_cross_device_error(&err) => {
                self.copy_and_commit_bundle(src, dest)?;
                let _ = fs::remove_file(src);
                Ok(())
            }
            Err(err) => Err(err).with_context(|| {
                format!(
                    "moving verified bundle {} to {}",
                    src.display(),
                    dest.display()
                )
            }),
        }
    }

    fn copy_and_commit_bundle(&self, src: &Path, dest: &Path) -> Result<()> {
        let tmp_dir = self.paths.tmp_dir();
        fs::create_dir_all(&tmp_dir)?;
        let stage = tmp_dir.join(format!("verified-{}.mup.part", Uuid::new_v4()));

        let copy_res = (|| -> Result<()> {
            let mut reader = File::open(src)
                .with_context(|| format!("opening staged bundle {}", src.display()))?;
            let mut writer = File::create(&stage)
                .with_context(|| format!("creating data staging file {}", stage.display()))?;
            std::io::copy(&mut reader, &mut writer)?;
            writer.flush()?;
            writer.sync_all()?;
            Ok(())
        })();

        if let Err(err) = copy_res {
            let _ = fs::remove_file(&stage);
            return Err(err);
        }

        if let Err(err) = fs::rename(&stage, dest) {
            let _ = fs::remove_file(&stage);
            return Err(err)
                .with_context(|| format!("renaming {} to {}", stage.display(), dest.display()));
        }

        if let Ok(dir) = File::open(self.downloaded_dir()) {
            dir.sync_all()?;
        }
        Ok(())
    }

    /// Moves a verified downloaded bundle into `/data/update/pending/` for `S30moldura-updater`.
    pub async fn stage_pending_install(&self) -> Result<PathBuf> {
        let _op = self.op_lock.lock().await;
        let bundle_path = {
            let guard = self.state.read().await;
            guard
                .downloaded_bundle
                .as_ref()
                .map(PathBuf::from)
                .filter(|p| p.exists())
        };

        let src = match bundle_path {
            Some(p) => p,
            None => find_first_mup(&self.downloaded_dir())
                .context("no downloaded update bundle ready to install")?,
        };

        fs::create_dir_all(self.pending_dir())?;
        let file_name = src.file_name().context("bundle missing file name")?;
        let dest = self.pending_dir().join(file_name);
        fs::rename(&src, &dest)?;
        if let Ok(dir) = File::open(self.pending_dir()) {
            let _ = dir.sync_all();
        }

        self.update_and_persist(|s| {
            s.state = UpdateState::Installing;
            s.downloaded_bundle = None;
            s.last_error = None;
            s.message = Some("Installing update to inactive slot…".to_owned());
        })
        .await?;

        Ok(dest)
    }

    /// Returns true if `now_utc` falls inside the configured night-dim window.
    pub fn is_in_night_window(
        &self,
        cfg: &moldura_core::AppConfig,
        now_utc: DateTime<Utc>,
    ) -> bool {
        let Some(start) = parse_hhmm(&cfg.night_dim.start_hhmm) else {
            return false;
        };
        let Some(end) = parse_hhmm(&cfg.night_dim.end_hhmm) else {
            return false;
        };
        let local: NaiveTime = cfg.local_now(now_utc).time();
        if start <= end {
            local >= start && local < end
        } else {
            local >= start || local < end
        }
    }

    /// Runs a single background poller iteration (check -> download -> optional auto_install).
    pub async fn run_poller_step(
        &self,
        upload_semaphore: &Semaphore,
        max_upload_permits: usize,
    ) -> Result<()> {
        self.preconditions_for_online_check()?;
        let cfg = self.storage.load_config().unwrap_or_default();
        if !cfg.updates.auto_check {
            return Ok(());
        }

        if upload_semaphore.available_permits() < max_upload_permits {
            return Ok(());
        }

        if let Some(feed) = self.check_for_update().await? {
            let rolled_back = self.state.read().await.rolled_back_version.clone();
            if rolled_back.as_deref() == Some(feed.version.as_str()) {
                info!(version = %feed.version, "skipping auto-download of previously rolled-back version");
                return Ok(());
            }
            if upload_semaphore.available_permits() < max_upload_permits {
                return Ok(());
            }
            self.download_available().await?;
            if cfg.updates.auto_install && self.is_in_night_window(&cfg, Utc::now()) {
                self.stage_pending_install().await?;
            }
        }
        Ok(())
    }

    /// Spawns the background update poller task.
    pub fn spawn_poller(
        self: &Arc<Self>,
        upload_semaphore: Arc<Semaphore>,
        max_upload_permits: usize,
    ) -> tokio::task::JoinHandle<()> {
        let client = Arc::clone(self);
        tokio::spawn(async move {
            let mut backoff_secs = 120u64;
            let mut initial_done = false;
            loop {
                let jitter = (Utc::now().timestamp_subsec_nanos() % 480) as u64;
                let wait = if !initial_done {
                    120 + jitter
                } else {
                    24 * 3600 + jitter
                };
                tokio::time::sleep(Duration::from_secs(wait)).await;

                if client.preconditions_for_online_check().is_err() {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
                initial_done = true;

                match client
                    .run_poller_step(&upload_semaphore, max_upload_permits)
                    .await
                {
                    Ok(()) => {
                        backoff_secs = 300;
                    }
                    Err(err) => {
                        warn!(error = %err, backoff_secs, "background update poller error");
                        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                        backoff_secs = (backoff_secs * 2).min(24 * 3600);
                    }
                }
            }
        })
    }
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

fn find_first_mup(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("mup") && p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::body::Body;
    use axum::extract::State as AxumState;
    use axum::http::{HeaderMap, StatusCode as AxumStatus};
    use axum::response::Response;
    use axum::routing::get;
    use axum::Router;
    use ed25519_dalek::{Signer, SigningKey};
    use moldura_core::status::NetworkStatus;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    use super::*;

    fn test_signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn build_test_mup(
        signing_key: &SigningKey,
        version: &str,
        board: &str,
        min_version: &str,
        boot_bytes: &[u8],
        rootfs_bytes: &[u8],
    ) -> Vec<u8> {
        let boot_sha = encode_hex(&Sha256::digest(boot_bytes));
        let rootfs_sha = encode_hex(&Sha256::digest(rootfs_bytes));
        let manifest = BundleManifest {
            version: version.to_owned(),
            board: board.to_owned(),
            min_version: min_version.to_owned(),
            boot_sha256: boot_sha,
            boot_size: boot_bytes.len() as u64,
            rootfs_sha256: rootfs_sha,
            rootfs_size: rootfs_bytes.len() as u64,
            notes: "Test release".to_owned(),
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = signing_key.sign(&manifest_bytes);
        let sig_hex = encode_hex(&sig.to_bytes());

        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);
            append_tar_bytes(&mut builder, "manifest.json", &manifest_bytes);
            append_tar_bytes(&mut builder, "manifest.sig", sig_hex.as_bytes());
            append_tar_bytes(&mut builder, "boot.vfat", boot_bytes);
            append_tar_bytes(&mut builder, "rootfs.squashfs", rootfs_bytes);
            builder.finish().unwrap();
        }
        tar_buf
    }

    fn append_tar_bytes(builder: &mut tar::Builder<&mut Vec<u8>>, name: &str, data: &[u8]) {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, data).unwrap();
    }

    fn setup_client(tmp: &TempDir, signing_key: &SigningKey, base_url: &str) -> Arc<UpdateClient> {
        let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
        let storage = Arc::new(PhotoStorage::new(paths.clone()));
        storage.ensure_dirs().unwrap();
        let pubkey_path = tmp.path().join("update.pub");
        fs::write(
            &pubkey_path,
            encode_hex(signing_key.verifying_key().as_bytes()),
        )
        .unwrap();

        let cfg = UpdateClientConfig {
            update_url: base_url.to_owned(),
            board: "rpi4".to_owned(),
            current_version: "0.1.0".to_owned(),
            slot: "A".to_owned(),
            pubkey_path,
        };
        Arc::new(UpdateClient::with_config(paths, storage, cfg))
    }

    fn mark_online(client: &UpdateClient) {
        fs::write(client.paths.time_synced_marker(), b"").unwrap();
        let net = NetworkStatus {
            state: NetworkState::Connected,
            interface: Some("wlan0".to_owned()),
            ssid: Some("Home".to_owned()),
            ip: Some("192.168.1.10".to_owned()),
            hostname: "moldura".to_owned(),
            ap: None,
        };
        fs::write(
            client.paths.network_status_file(),
            serde_json::to_vec(&net).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn semver_ordering_and_signature_verification() {
        assert!(SemVer::parse("0.2.0").unwrap() > SemVer::parse("0.1.0").unwrap());
        assert!(SemVer::parse("v1.0.0").unwrap() > SemVer::parse("1.0.0-rc1").unwrap());

        let key = test_signing_key();
        let pubkey_hex = encode_hex(key.verifying_key().as_bytes());
        let msg = b"hello moldura";
        let sig = key.sign(msg);
        let sig_hex = encode_hex(&sig.to_bytes());

        verify_ed25519(pubkey_hex.as_bytes(), msg, sig_hex.as_bytes()).unwrap();
        verify_ed25519(key.verifying_key().as_bytes(), msg, &sig.to_bytes()).unwrap();
        assert!(verify_ed25519(pubkey_hex.as_bytes(), b"tampered", sig_hex.as_bytes()).is_err());
    }

    #[test]
    fn bundle_verification_rejects_tampered_or_wrong_board() {
        let tmp = tempfile::tempdir().unwrap();
        let key = test_signing_key();
        let pubkey_bytes = key.verifying_key().to_bytes();

        let mup = build_test_mup(&key, "0.2.0", "rpi4", "0.1.0", b"bootimg", b"rootfsimg");
        let path = tmp.path().join("good.mup");
        fs::write(&path, &mup).unwrap();

        let manifest = verify_bundle_file(&path, &pubkey_bytes, "rpi4", "0.1.0", false).unwrap();
        assert_eq!(manifest.version, "0.2.0");

        // Wrong board rejected
        assert!(verify_bundle_file(&path, &pubkey_bytes, "qemu", "0.1.0", false).is_err());
        // Older/same version rejected when allow_same_or_older=false
        assert!(verify_bundle_file(&path, &pubkey_bytes, "rpi4", "0.2.0", false).is_err());
        // Too old current version (< min_version) rejected
        assert!(verify_bundle_file(&path, &pubkey_bytes, "rpi4", "0.0.9", false).is_err());
        // Wrong key rejected
        let wrong_key = SigningKey::from_bytes(&[99u8; 32]);
        assert!(verify_bundle_file(
            &path,
            wrong_key.verifying_key().as_bytes(),
            "rpi4",
            "0.1.0",
            false
        )
        .is_err());
    }

    #[tokio::test]
    async fn online_check_requires_time_synced_and_connected_network() {
        let tmp = tempfile::tempdir().unwrap();
        let key = test_signing_key();
        let client = setup_client(&tmp, &key, "http://127.0.0.1:9");

        // Neither time-synced nor network connected
        assert!(client.check_for_update().await.is_err());

        // Time synced, but network is setup_ap
        fs::write(client.paths.time_synced_marker(), b"").unwrap();
        let ap_net = NetworkStatus {
            state: NetworkState::SetupAp,
            ..Default::default()
        };
        fs::write(
            client.paths.network_status_file(),
            serde_json::to_vec(&ap_net).unwrap(),
        )
        .unwrap();
        assert!(client.check_for_update().await.is_err());
    }

    #[derive(Clone)]
    struct MockFeedState {
        feed_json: Vec<u8>,
        feed_sig: Vec<u8>,
        bundle: Vec<u8>,
        bundle_hits: Arc<AtomicUsize>,
    }

    #[tokio::test]
    async fn check_resumable_range_download_and_stage_pending() {
        let key = test_signing_key();
        let bundle = build_test_mup(&key, "0.2.0", "rpi4", "0.1.0", &[1u8; 4096], &[2u8; 8192]);
        let bundle_sha = encode_hex(&Sha256::digest(&bundle));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let feed = UpdateFeed {
            version: "0.2.0".to_owned(),
            url: format!("{base_url}/moldura-0.2.0-rpi4.mup"),
            size: bundle.len() as u64,
            sha256: bundle_sha,
            notes: "Bugfixes".to_owned(),
            min_version: "0.1.0".to_owned(),
            released_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let feed_json = serde_json::to_vec(&feed).unwrap();
        let feed_sig = encode_hex(&key.sign(&feed_json).to_bytes()).into_bytes();

        let hits = Arc::new(AtomicUsize::new(0));
        let mock_state = MockFeedState {
            feed_json,
            feed_sig,
            bundle: bundle.clone(),
            bundle_hits: Arc::clone(&hits),
        };

        let app = Router::new()
            .route(
                "/latest-rpi4.json",
                get(|AxumState(s): AxumState<MockFeedState>| async move { s.feed_json }),
            )
            .route(
                "/latest-rpi4.json.sig",
                get(|AxumState(s): AxumState<MockFeedState>| async move { s.feed_sig }),
            )
            .route(
                "/moldura-0.2.0-rpi4.mup",
                get(
                    |AxumState(s): AxumState<MockFeedState>, headers: HeaderMap| async move {
                        s.bundle_hits.fetch_add(1, Ordering::SeqCst);
                        let total = s.bundle.len();
                        if let Some(range_val) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
                            if let Some(start_str) = range_val
                                .strip_prefix("bytes=")
                                .and_then(|r| r.strip_suffix('-'))
                            {
                                if let Ok(start) = start_str.parse::<usize>() {
                                    if start < total {
                                        let slice = s.bundle[start..].to_vec();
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
                            .body(Body::from(s.bundle))
                            .unwrap()
                    },
                ),
            )
            .with_state(mock_state);

        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let client = setup_client(&tmp, &key, &base_url);
        mark_online(&client);

        let found = client.check_for_update().await.unwrap().unwrap();
        assert_eq!(found.version, "0.2.0");
        // Ephemeral check states must stay in RAM without writing status.json to /data.
        assert!(!client.update_status_file().exists());

        // Pre-seed a partial .part file to test HTTP Range resume!
        fs::create_dir_all(client.paths.tmp_dir()).unwrap();
        let split = bundle.len() / 2;
        fs::write(client.part_path("0.2.0"), &bundle[..split]).unwrap();

        let downloaded = client.download_available().await.unwrap();
        assert!(downloaded.exists());
        assert_eq!(fs::read(&downloaded).unwrap(), bundle);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let status = client.status().await;
        assert_eq!(status.state, UpdateState::Downloaded);
        assert_eq!(status.progress_pct, 100);
        // Cross-reboot Downloaded state MUST be persisted to /data/update/status.json.
        assert!(client.update_status_file().exists());

        let pending = client.stage_pending_install().await.unwrap();
        assert!(pending.exists());
        assert!(!downloaded.exists());

        let status = client.status().await;
        assert_eq!(status.state, UpdateState::Installing);
        assert!(client.update_status_file().exists());

        server_task.abort();
    }

    #[tokio::test]
    async fn check_for_update_up_to_date_does_not_write_status_file() {
        let key = test_signing_key();
        let feed = UpdateFeed {
            version: "0.1.0".to_owned(),
            url: "http://127.0.0.1:9/unused.mup".to_owned(),
            size: 1024,
            sha256: "00".repeat(32),
            notes: String::new(),
            min_version: "0.1.0".to_owned(),
            released_at: "2026-01-01T00:00:00Z".to_owned(),
        };
        let feed_json = serde_json::to_vec(&feed).unwrap();
        let feed_sig = encode_hex(&key.sign(&feed_json).to_bytes()).into_bytes();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let mock_state = MockFeedState {
            feed_json,
            feed_sig,
            bundle: Vec::new(),
            bundle_hits: Arc::new(AtomicUsize::new(0)),
        };

        let app = Router::new()
            .route(
                "/latest-rpi4.json",
                get(|AxumState(s): AxumState<MockFeedState>| async move { s.feed_json }),
            )
            .route(
                "/latest-rpi4.json.sig",
                get(|AxumState(s): AxumState<MockFeedState>| async move { s.feed_sig }),
            )
            .with_state(mock_state);

        let server_task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let client = setup_client(&tmp, &key, &base_url);
        mark_online(&client);

        let found = client.check_for_update().await.unwrap();
        assert!(found.is_none());
        assert!(!client.update_status_file().exists());
        assert_eq!(client.status().await.state, UpdateState::Idle);

        server_task.abort();
    }

    #[tokio::test]
    async fn status_refreshes_from_disk_while_handed_off_to_updater() {
        let tmp = tempfile::tempdir().unwrap();
        let key = test_signing_key();
        let client = setup_client(&tmp, &key, "http://127.0.0.1:9");

        // Simulate stage_pending_install() handing off to S30moldura-updater.
        client
            .update_and_persist(|s| {
                s.state = UpdateState::Installing;
                s.progress_pct = 0;
                s.message = Some("Installing update to inactive slot…".to_owned());
            })
            .await
            .unwrap();

        // External moldura-update writes progress to status.json.
        fs::write(
            client.update_status_file(),
            r#"{"state":"installing","progress_pct":55,"message":"Writing rootfs to slot B…"}"#,
        )
        .unwrap();
        let st = client.status().await;
        assert_eq!(st.state, UpdateState::Installing);
        assert_eq!(st.progress_pct, 55);
        assert_eq!(st.message.as_deref(), Some("Writing rootfs to slot B…"));

        // External moldura-update writes failure to status.json.
        fs::write(
            client.update_status_file(),
            r#"{"state":"failed","progress_pct":0,"message":"Update signature invalid","last_error":"Ed25519 verification failed"}"#,
        )
        .unwrap();
        let st = client.status().await;
        assert_eq!(st.state, UpdateState::Failed);
        assert_eq!(
            st.last_error.as_deref(),
            Some("Ed25519 verification failed")
        );
    }

    #[test]
    fn copy_and_commit_bundle_atomically_commits_cross_device_source() {
        let tmp = tempfile::tempdir().unwrap();
        let key = test_signing_key();
        let client = setup_client(&tmp, &key, "http://127.0.0.1:9");

        let src = tmp.path().join("ram-staged.mup");
        let payload = b"verified-mup-payload-bytes";
        fs::write(&src, payload).unwrap();

        fs::create_dir_all(client.downloaded_dir()).unwrap();
        let dest = client.downloaded_bundle_path("0.2.0");
        client.copy_and_commit_bundle(&src, &dest).unwrap();

        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert_eq!(
            fs::read_dir(client.paths.tmp_dir()).unwrap().count(),
            0,
            "staging temp file must be renamed away from /data/.tmp"
        );
    }
}
