use moldura_display::{run, DisplayConfig};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();

    let mut cfg = DisplayConfig::from_env();
    if !cfg.apply_args(std::env::args().skip(1))? {
        println!(
            "Usage: moldura-display [--desktop | --drm] [--size WxH] [--rotation 0|90|180|270] [--screenshot PATH] [--show-touches]"
        );
        return Ok(());
    }

    run(cfg)
}
