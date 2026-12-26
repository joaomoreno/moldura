use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use moldura_core::{MolduraPaths, PhotoStorage, WriterLock};
use tokio::sync::Semaphore;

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

#[derive(Clone)]
pub struct WebState {
    pub storage: Arc<PhotoStorage>,
    pub writer_lock: Arc<WriterLock>,
    pub paths: MolduraPaths,
    pub upload_semaphore: Arc<Semaphore>,
    pub started_at: Instant,
    pub hostname: String,
}

pub fn build_router(_state: WebState) -> Router {
    todo!("implemented in issue 012")
}

pub async fn run(_cfg: WebConfig) -> anyhow::Result<()> {
    todo!("implemented in issue 012")
}
