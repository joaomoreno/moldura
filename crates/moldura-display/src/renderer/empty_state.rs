use moldura_core::{ApCredentials, NetworkState};

use crate::state::{MessageLevel, StatusOverlay};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyStateLine {
    pub text: String,
    pub scale_mul: u32,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyStateLayoutPlan {
    pub lines: Vec<EmptyStateLine>,
    pub qr_credentials: Option<ApCredentials>,
}

/// Builds the lines and optional QR credentials for `RenderView::EmptyState`.
pub fn build_empty_state_plan(
    status: &StatusOverlay,
    ap: Option<&ApCredentials>,
) -> EmptyStateLayoutPlan {
    let mut lines = vec![EmptyStateLine {
        text: "NO PHOTOS YET".to_owned(),
        scale_mul: 2,
        is_error: false,
    }];
    let mut qr_credentials = None;

    let hostname_url = format!("HTTP://{}.LOCAL", status.hostname.to_ascii_uppercase());

    match status.network_state {
        NetworkState::Unconfigured => {
            lines.push(EmptyStateLine {
                text: "WI-FI NOT CONFIGURED".to_owned(),
                scale_mul: 1,
                is_error: false,
            });
            lines.push(EmptyStateLine {
                text: "ADD wifi.conf TO BOOT PARTITION".to_owned(),
                scale_mul: 1,
                is_error: false,
            });
            lines.push(EmptyStateLine {
                text: "OR CONNECT ETHERNET CABLE".to_owned(),
                scale_mul: 1,
                is_error: false,
            });
        }
        NetworkState::SetupAp => {
            lines.push(EmptyStateLine {
                text: "CONNECT TO SETUP WI-FI:".to_owned(),
                scale_mul: 1,
                is_error: false,
            });
            if let Some(creds) = ap {
                if !creds.ssid.is_empty() {
                    lines.push(EmptyStateLine {
                        text: format!("SSID: {}", creds.ssid),
                        scale_mul: 1,
                        is_error: false,
                    });
                    if !creds.password.is_empty() {
                        lines.push(EmptyStateLine {
                            text: format!("PASS: {}", creds.password),
                            scale_mul: 1,
                            is_error: false,
                        });
                    }
                    qr_credentials = Some(creds.clone());
                }
            }
            lines.push(EmptyStateLine {
                text: format!("THEN OPEN {hostname_url}"),
                scale_mul: 1,
                is_error: false,
            });
            if let Some(ip) = &status.ip {
                lines.push(EmptyStateLine {
                    text: format!("OR HTTP://{ip}"),
                    scale_mul: 1,
                    is_error: false,
                });
            }
        }
        _ => {
            lines.push(EmptyStateLine {
                text: "UPLOAD PHOTOS AT:".to_owned(),
                scale_mul: 1,
                is_error: false,
            });
            lines.push(EmptyStateLine {
                text: hostname_url,
                scale_mul: 1,
                is_error: false,
            });
            if let Some(ip) = &status.ip {
                lines.push(EmptyStateLine {
                    text: format!("OR HTTP://{ip}"),
                    scale_mul: 1,
                    is_error: false,
                });
            } else if status.network_state == NetworkState::Connecting {
                lines.push(EmptyStateLine {
                    text: "CONNECTING TO WI-FI...".to_owned(),
                    scale_mul: 1,
                    is_error: false,
                });
            }
        }
    }

    for msg in &status.messages {
        if msg.level == MessageLevel::Error {
            lines.push(EmptyStateLine {
                text: msg.text.clone(),
                scale_mul: 1,
                is_error: true,
            });
        }
    }

    EmptyStateLayoutPlan {
        lines,
        qr_credentials,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StatusMessage;

    #[test]
    fn connected_empty_state_shows_both_local_and_ip() {
        let status = StatusOverlay {
            hostname: "moldura".to_owned(),
            ip: Some("192.168.1.42".to_owned()),
            network_state: NetworkState::Connected,
            messages: vec![],
        };
        let plan = build_empty_state_plan(&status, None);
        let texts: Vec<&str> = plan.lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"NO PHOTOS YET"));
        assert!(texts.contains(&"HTTP://MOLDURA.LOCAL"));
        assert!(texts.contains(&"OR HTTP://192.168.1.42"));
        assert!(plan.qr_credentials.is_none());
    }

    #[test]
    fn setup_ap_empty_state_shows_ssid_password_and_qr() {
        let status = StatusOverlay {
            hostname: "moldura".to_owned(),
            ip: Some("192.168.4.1".to_owned()),
            network_state: NetworkState::SetupAp,
            messages: vec![],
        };
        let ap = ApCredentials {
            ssid: "Moldura-1234".to_owned(),
            password: "frame-setup".to_owned(),
        };
        let plan = build_empty_state_plan(&status, Some(&ap));
        let texts: Vec<&str> = plan.lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"SSID: Moldura-1234"));
        assert!(texts.contains(&"PASS: frame-setup"));
        assert!(texts.contains(&"THEN OPEN HTTP://MOLDURA.LOCAL"));
        assert!(texts.contains(&"OR HTTP://192.168.4.1"));
        assert_eq!(plan.qr_credentials, Some(ap));
    }

    #[test]
    fn unconfigured_empty_state_shows_wifi_instructions_and_errors() {
        let status = StatusOverlay {
            hostname: "moldura".to_owned(),
            ip: None,
            network_state: NetworkState::Unconfigured,
            messages: vec![StatusMessage {
                level: MessageLevel::Error,
                text: "Storage is read-only".to_owned(),
            }],
        };
        let plan = build_empty_state_plan(&status, None);
        let texts: Vec<&str> = plan.lines.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"WI-FI NOT CONFIGURED"));
        assert!(plan
            .lines
            .iter()
            .any(|l| l.is_error && l.text == "Storage is read-only"));
    }
}
