use moldura_core::MolduraPaths;

#[derive(Debug, Clone)]
pub struct DisplayConfig {
    pub paths: MolduraPaths,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            paths: MolduraPaths::from_env(),
        }
    }
}

pub fn run(_cfg: DisplayConfig) -> anyhow::Result<()> {
    #[cfg(all(not(feature = "desktop-backend"), not(feature = "drm-backend")))]
    {
        anyhow::bail!(
            "moldura-display was compiled without a display backend (enable `desktop-backend` or `drm-backend`)"
        );
    }

    #[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
    {
        todo!("implemented in issue 013")
    }
}
