use moldura_display::{run, DisplayConfig};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    run(DisplayConfig::default())
}
