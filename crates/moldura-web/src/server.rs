use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::DefaultBodyLimit;
use axum::Router;
use moldura_core::{MolduraPaths, PhotoStorage, WriterLock};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tracing::{info, warn};

use crate::mdns::MdnsResponder;
use crate::{auth, export, routes, setup, update};

const MAX_REQUEST_BODY_BYTES: usize = 512 * 1024 * 1024;
const TWO_GIB_KB: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub paths: MolduraPaths,
    pub bind_addr: SocketAddr,
    pub hostname: String,
    pub disable_mdns: bool,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            paths: MolduraPaths::from_env(),
            bind_addr: SocketAddr::from(([0, 0, 0, 0], 8080)),
            hostname: "moldura".to_owned(),
            disable_mdns: false,
        }
    }
}

impl WebConfig {
    /// Builds `WebConfig` from environment variables (`MOLDURA_DATA_DIR`,
    /// `MOLDURA_RUN_DIR`, `MOLDURA_HTTP_PORT`, `MOLDURA_HOSTNAME`, `MOLDURA_DISABLE_MDNS`).
    pub fn from_env() -> Self {
        let port = std::env::var("MOLDURA_HTTP_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(8080);

        let hostname = std::env::var("MOLDURA_HOSTNAME")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "moldura".to_owned());

        let disable_mdns = std::env::var("MOLDURA_DISABLE_MDNS").ok().is_some_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        });

        Self {
            paths: MolduraPaths::from_env(),
            bind_addr: SocketAddr::from(([0, 0, 0, 0], port)),
            hostname,
            disable_mdns,
        }
    }
}

#[derive(Clone)]
pub struct WebState {
    pub storage: Arc<PhotoStorage>,
    pub writer_lock: Arc<WriterLock>,
    pub paths: MolduraPaths,
    pub upload_semaphore: Arc<Semaphore>,
    pub started_at: Instant,
    pub hostname: String,
}

/// Returns `1` on devices with <= 2 GiB RAM (read from `/proc/meminfo`), `2` otherwise.
pub fn default_upload_concurrency() -> usize {
    let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") else {
        return 2;
    };
    parse_upload_concurrency_from_meminfo(&meminfo)
}

fn parse_upload_concurrency_from_meminfo(meminfo: &str) -> usize {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok());
            if let Some(kb) = kb {
                return if kb <= TWO_GIB_KB { 1 } else { 2 };
            }
        }
    }
    2
}

pub fn build_router(state: WebState) -> Router {
    let auth_state = auth::AuthState::from_env(&state.paths, &state.hostname);
    build_router_with_auth(state, auth_state)
}

pub fn build_router_with_auth(state: WebState, auth_state: auth::AuthState) -> Router {
    routes::router()
        .merge(auth::router())
        .merge(export::router())
        .merge(setup::router())
        .merge(update::router())
        .fallback(routes::static_handler)
        .layer(auth::layer(auth_state))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .with_state(state)
}

pub async fn run(cfg: WebConfig) -> anyhow::Result<()> {
    let storage = Arc::new(PhotoStorage::new(cfg.paths.clone()));
    storage.ensure_dirs().context("ensuring data/run dirs")?;
    let writer_lock = Arc::new(
        storage
            .acquire_writer_lock()
            .context("acquiring single-writer lock")?,
    );
    let report = storage
        .recover_and_cleanup(&writer_lock)
        .context("running startup recovery")?;
    info!(
        removed_tmp = report.removed_tmp_files,
        removed_orphan_thumbs = report.removed_orphan_thumbs,
        missing_thumbs = report.photos_missing_thumbs,
        "startup storage recovery complete"
    );

    let concurrency = default_upload_concurrency();
    let state = WebState {
        storage,
        writer_lock,
        paths: cfg.paths.clone(),
        upload_semaphore: Arc::new(Semaphore::new(concurrency)),
        started_at: Instant::now(),
        hostname: cfg.hostname.clone(),
    };

    let listener = TcpListener::bind(cfg.bind_addr)
        .await
        .with_context(|| format!("binding HTTP listener on {}", cfg.bind_addr))?;
    let local_addr = listener.local_addr()?;
    info!(addr = %local_addr, hostname = %cfg.hostname, concurrency, "moldura-web listening");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mdns_holder: Arc<Mutex<Option<MdnsResponder>>> = Arc::new(Mutex::new(None));
    let mut mdns_retry_task = None;

    if !cfg.disable_mdns {
        match MdnsResponder::start(&cfg.hostname, local_addr.port()) {
            Ok(responder) => {
                if let Ok(mut guard) = mdns_holder.lock() {
                    *guard = Some(responder);
                }
            }
            Err(err) => {
                warn!(error = %err, "mDNS startup failed; will retry on network.json changes");
                let network_file = cfg.paths.network_status_file();
                let hostname = cfg.hostname.clone();
                let port = local_addr.port();
                let holder = Arc::clone(&mdns_holder);
                let mut rx = shutdown_rx.clone();
                mdns_retry_task = Some(tokio::spawn(async move {
                    let mut last_bytes = std::fs::read(&network_file).ok();
                    loop {
                        tokio::select! {
                            _ = rx.changed() => break,
                            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        }
                        let current_bytes = std::fs::read(&network_file).ok();
                        if current_bytes == last_bytes {
                            continue;
                        }
                        last_bytes = current_bytes;
                        match MdnsResponder::start(&hostname, port) {
                            Ok(responder) => {
                                if let Ok(mut guard) = holder.lock() {
                                    *guard = Some(responder);
                                }
                                break;
                            }
                            Err(retry_err) => {
                                warn!(error = %retry_err, "mDNS retry failed; continuing HTTP");
                            }
                        }
                    }
                }));
            }
        }
    }

    let app = build_router(state);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("serving HTTP")?;

    let _ = shutdown_tx.send(true);
    if let Some(task) = mdns_retry_task {
        let _ = task.await;
    }
    if let Ok(mut guard) = mdns_holder.lock() {
        if let Some(responder) = guard.take() {
            responder.shutdown();
        }
    }

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_concurrency() {
        let rpi_2gb = "MemTotal:        1920000 kB\nMemFree:          100000 kB\n";
        assert_eq!(parse_upload_concurrency_from_meminfo(rpi_2gb), 1);

        let rpi_4gb = "MemTotal:        3884000 kB\nMemFree:         2000000 kB\n";
        assert_eq!(parse_upload_concurrency_from_meminfo(rpi_4gb), 2);
    }

    #[tokio::test]
    async fn second_instance_refuses_to_start_when_writer_lock_held() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
        let storage = PhotoStorage::new(paths.clone());
        storage.ensure_dirs().unwrap();
        let _held_lock = storage.acquire_writer_lock().unwrap();

        let cfg = WebConfig {
            paths,
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            hostname: "test-frame".to_owned(),
            disable_mdns: true,
        };

        let err = run(cfg).await.unwrap_err();
        assert!(
            err.to_string().contains("acquiring single-writer lock"),
            "unexpected error: {err:#}"
        );
    }
}
