use moldura_web::{run, WebConfig};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--verify-ed25519") {
        if args.len() != 5 {
            anyhow::bail!("Usage: moldura-web --verify-ed25519 <pubkey> <file> <sig>");
        }
        let pubkey = std::fs::read(&args[2])?;
        let payload = std::fs::read(&args[3])?;
        let sig = std::fs::read(&args[4])?;
        return moldura_web::update_client::verify_ed25519(&pubkey, &payload, &sig);
    }

    tracing_subscriber::fmt::init();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(WebConfig::from_env()))
}
