use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkState {
    #[default]
    Unknown,
    Unconfigured,
    Connecting,
    Connected,
    Failed,
    SetupAp,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ApCredentials {
    #[serde(default)]
    pub ssid: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatus {
    #[serde(default)]
    pub state: NetworkState,
    #[serde(default)]
    pub interface: Option<String>,
    #[serde(default)]
    pub ssid: Option<String>,
    #[serde(default)]
    pub ip: Option<String>,
    #[serde(default = "default_hostname")]
    pub hostname: String,
    #[serde(default)]
    pub ap: Option<ApCredentials>,
}

fn default_hostname() -> String {
    "moldura".to_owned()
}

impl Default for NetworkStatus {
    fn default() -> Self {
        Self {
            state: NetworkState::Unknown,
            interface: None,
            ssid: None,
            ip: None,
            hostname: default_hostname(),
            ap: None,
        }
    }
}

impl NetworkStatus {
    /// Parses `network.json` tolerantly; corrupt or unreadable data yields `Unknown`.
    pub fn parse_tolerant(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataStatus {
    Ok,
    Readonly,
    Failed,
    #[default]
    Unknown,
}

impl DataStatus {
    /// Parses `data-status` tolerantly; missing or unknown values yield `Unknown`.
    pub fn parse_tolerant(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "ok" => Self::Ok,
            "readonly" => Self::Readonly,
            "failed" => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_status_tolerant_parsing() {
        let valid = br#"{"state":"connected","interface":"wlan0","ssid":"HomeWiFi","ip":"192.168.1.42","hostname":"frame","extra":123}"#;
        let parsed = NetworkStatus::parse_tolerant(valid);
        assert_eq!(parsed.state, NetworkState::Connected);
        assert_eq!(parsed.ip.as_deref(), Some("192.168.1.42"));
        assert_eq!(parsed.hostname, "frame");

        let corrupt = NetworkStatus::parse_tolerant(b"{not json");
        assert_eq!(corrupt.state, NetworkState::Unknown);
        assert_eq!(corrupt.hostname, "moldura");
    }

    #[test]
    fn data_status_tolerant_parsing() {
        assert_eq!(DataStatus::parse_tolerant("ok\n"), DataStatus::Ok);
        assert_eq!(DataStatus::parse_tolerant("READONLY"), DataStatus::Readonly);
        assert_eq!(DataStatus::parse_tolerant(" failed "), DataStatus::Failed);
        assert_eq!(DataStatus::parse_tolerant("garbage"), DataStatus::Unknown);
        assert_eq!(DataStatus::parse_tolerant(""), DataStatus::Unknown);
    }
}
