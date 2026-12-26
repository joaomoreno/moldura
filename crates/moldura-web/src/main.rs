use moldura_web::{run, WebConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    run(WebConfig::from_env()).await
}
