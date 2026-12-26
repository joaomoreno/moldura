use std::fmt;

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use tracing::{info, warn};

const SERVICE_TYPE: &str = "_http._tcp.local.";

pub struct MdnsResponder {
    daemon: ServiceDaemon,
    fullname: String,
}

impl fmt::Debug for MdnsResponder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MdnsResponder")
            .field("fullname", &self.fullname)
            .finish()
    }
}

impl MdnsResponder {
    /// Starts the mDNS responder advertising `_http._tcp.local.` for `<hostname>.local.` on `port`.
    pub fn start(hostname: &str, port: u16) -> Result<Self> {
        let clean_host = sanitize_hostname(hostname);
        let host_fqdn = format!("{clean_host}.local.");

        let daemon = ServiceDaemon::new().context("creating mDNS daemon")?;
        let service_info = ServiceInfo::new(SERVICE_TYPE, clean_host, &host_fqdn, "", port, None)
            .context("building mDNS service info")?
            .enable_addr_auto();

        let fullname = service_info.get_fullname().to_owned();
        daemon
            .register(service_info)
            .context("registering mDNS service")?;

        info!(hostname = %host_fqdn, port, fullname = %fullname, "mDNS responder started");

        Ok(Self { daemon, fullname })
    }

    /// Unregisters the service and shuts down the mDNS daemon cleanly.
    pub fn shutdown(self) {
        if let Err(err) = self.daemon.unregister(&self.fullname) {
            warn!(error = %err, fullname = %self.fullname, "failed to unregister mDNS service");
        }
        if let Err(err) = self.daemon.shutdown() {
            warn!(error = %err, "failed to shut down mDNS daemon");
        }
    }
}

fn sanitize_hostname(raw: &str) -> &str {
    let trimmed = raw.trim().trim_end_matches('.');
    let without_local = trimmed.strip_suffix(".local").unwrap_or(trimmed);
    if without_local.is_empty() {
        "moldura"
    } else {
        without_local
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_hostname_strips_local_suffix_and_dots() {
        assert_eq!(sanitize_hostname("moldura"), "moldura");
        assert_eq!(sanitize_hostname("frame.local."), "frame");
        assert_eq!(sanitize_hostname("frame.local"), "frame");
        assert_eq!(sanitize_hostname("  "), "moldura");
    }
}
