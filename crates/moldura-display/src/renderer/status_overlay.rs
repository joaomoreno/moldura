use std::time::{Duration, Instant};

use glow::HasContext;
use moldura_core::{ApCredentials, MolduraPaths, NetworkState, NetworkStatus};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::state::{MessageLevel, StatusMessage, StatusOverlay};

pub const INFO_BANNER_DURATION: Duration = Duration::from_secs(10);

/// Builds the standard Wi-Fi QR payload (`WIFI:T:WPA;S:<ssid>;P:<pw>;;`).
pub fn build_wifi_qr_payload(ssid: &str, password: &str) -> String {
    let esc_ssid = escape_qr_field(ssid);
    let esc_pw = escape_qr_field(password);
    if password.is_empty() {
        format!("WIFI:T:nopass;S:{esc_ssid};;")
    } else {
        format!("WIFI:T:WPA;S:{esc_ssid};P:{esc_pw};;")
    }
}

fn escape_qr_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Generates an RGBA8 bitmap for a Wi-Fi QR code with a 2-module white quiet zone.
pub fn build_wifi_qr_rgba(ssid: &str, password: &str) -> Option<(u32, u32, Vec<u8>)> {
    if ssid.is_empty() {
        return None;
    }
    let payload = build_wifi_qr_payload(ssid, password);
    let qr = QrCode::encode_text(&payload, QrCodeEcc::Medium).ok()?;
    let qr_size = qr.size() as u32;
    let quiet = 2u32;
    let total = qr_size + quiet * 2;
    let mut rgba = vec![255u8; (total * total * 4) as usize];

    for y in 0..qr_size {
        for x in 0..qr_size {
            if qr.get_module(x as i32, y as i32) {
                let px = x + quiet;
                let py = y + quiet;
                let idx = ((py * total + px) * 4) as usize;
                rgba[idx] = 0;
                rgba[idx + 1] = 0;
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
    }

    Some((total, total, rgba))
}

#[derive(Debug, Clone)]
pub struct BannerLine {
    pub level: MessageLevel,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct OverlayContent {
    pub lines: Vec<BannerLine>,
    pub ap: Option<ApCredentials>,
}

/// Tracks transient vs. persistent visibility for `StatusOverlay` messages.
pub struct StatusOverlayTracker {
    info_visible_until: Instant,
    last_info_signature: Vec<String>,
    cached_ap: Option<ApCredentials>,
    last_ap_check: Option<Instant>,
    qr_cache_key: Option<(String, String)>,
    qr_texture: Option<(glow::Texture, u32, u32)>,
}

impl StatusOverlayTracker {
    pub fn new(now: Instant) -> Self {
        Self {
            info_visible_until: now + INFO_BANNER_DURATION,
            last_info_signature: Vec::new(),
            cached_ap: None,
            last_ap_check: None,
            qr_cache_key: None,
            qr_texture: None,
        }
    }

    /// Reads `ApCredentials` from `network.json` when `SetupAp` is active (rate-limited to 1/sec).
    pub fn resolve_ap(
        &mut self,
        paths: &MolduraPaths,
        overlay: &StatusOverlay,
        now: Instant,
    ) -> Option<ApCredentials> {
        if overlay.network_state != NetworkState::SetupAp {
            return None;
        }
        let should_refresh = self
            .last_ap_check
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1));
        if should_refresh {
            self.last_ap_check = Some(now);
            if let Ok(bytes) = std::fs::read(paths.network_status_file()) {
                let net = NetworkStatus::parse_tolerant(&bytes);
                if net.ap.is_some() {
                    self.cached_ap = net.ap;
                }
            }
        }
        self.cached_ap.clone()
    }

    /// Computes which lines should currently be displayed for `overlay` at timestamp `now`.
    pub fn visible_content(
        &mut self,
        paths: &MolduraPaths,
        overlay: &StatusOverlay,
        now: Instant,
    ) -> OverlayContent {
        let ap = self.resolve_ap(paths, overlay, now);

        let info_sig: Vec<String> = overlay
            .messages
            .iter()
            .filter(|m| m.level == MessageLevel::Info)
            .map(|m| m.text.clone())
            .collect();
        if info_sig != self.last_info_signature {
            self.last_info_signature = info_sig;
            self.info_visible_until = now + INFO_BANNER_DURATION;
        }

        let show_info =
            overlay.network_state == NetworkState::SetupAp || now < self.info_visible_until;

        let mut lines = Vec::new();
        for StatusMessage { level, text } in &overlay.messages {
            if *level == MessageLevel::Error || show_info {
                lines.push(BannerLine {
                    level: *level,
                    text: text.clone(),
                });
            }
        }

        if overlay.network_state == NetworkState::SetupAp {
            if let Some(creds) = &ap {
                if !creds.password.is_empty() {
                    lines.push(BannerLine {
                        level: MessageLevel::Info,
                        text: format!("Wi-Fi Pass: {}", creds.password),
                    });
                }
            }
        }

        OverlayContent { lines, ap }
    }

    /// Returns or creates the GL texture for the `SetupAp` QR code.
    ///
    /// # Safety
    /// Requires a current GL/GLES context.
    pub unsafe fn ensure_qr_texture(
        &mut self,
        gl: &glow::Context,
        ssid: &str,
        password: &str,
    ) -> Option<(glow::Texture, u32, u32)> {
        let key = (ssid.to_owned(), password.to_owned());
        if self.qr_cache_key.as_ref() == Some(&key) {
            return self.qr_texture;
        }

        if let Some((old_tex, _, _)) = self.qr_texture.take() {
            gl.delete_texture(old_tex);
        }
        self.qr_cache_key = Some(key);

        let (w, h, rgba) = build_wifi_qr_rgba(ssid, password)?;
        let tex = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::NEAREST as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::NEAREST as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA as i32,
            w as i32,
            h as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&rgba)),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);

        self.qr_texture = Some((tex, w, h));
        self.qr_texture
    }

    /// # Safety
    /// Requires a current GL/GLES context.
    pub unsafe fn destroy(&mut self, gl: &glow::Context) {
        if let Some((tex, _, _)) = self.qr_texture.take() {
            gl.delete_texture(tex);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_qr_payload_and_rgba_generation() {
        assert_eq!(
            build_wifi_qr_payload("Moldura-Setup", "secret123"),
            "WIFI:T:WPA;S:Moldura-Setup;P:secret123;;"
        );
        assert_eq!(
            build_wifi_qr_payload("OpenNet", ""),
            "WIFI:T:nopass;S:OpenNet;;"
        );
        let (w, h, rgba) = build_wifi_qr_rgba("Moldura-Setup", "secret123").unwrap();
        assert_eq!(w, h);
        assert!(w >= 25);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(build_wifi_qr_rgba("", "pw").is_none());
    }

    #[test]
    fn info_messages_expire_while_errors_persist() {
        let dir = tempfile::tempdir().unwrap();
        let paths = MolduraPaths::new(dir.path().join("data"), dir.path().join("run"));
        let t0 = Instant::now();
        let mut tracker = StatusOverlayTracker::new(t0);

        let overlay = StatusOverlay {
            hostname: "moldura".to_owned(),
            ip: Some("192.168.1.50".to_owned()),
            network_state: NetworkState::Connected,
            messages: vec![
                StatusMessage {
                    level: MessageLevel::Info,
                    text: "Connecting...".to_owned(),
                },
                StatusMessage {
                    level: MessageLevel::Error,
                    text: "Storage is read-only".to_owned(),
                },
            ],
        };

        let c1 = tracker.visible_content(&paths, &overlay, t0 + Duration::from_secs(2));
        assert_eq!(c1.lines.len(), 2);

        // Info message timer was reset at t0+2s, so at t0+13s (> 10s later) only the error persists.
        let c2 = tracker.visible_content(&paths, &overlay, t0 + Duration::from_secs(13));
        assert_eq!(c2.lines.len(), 1);
        assert_eq!(c2.lines[0].level, MessageLevel::Error);
        assert_eq!(c2.lines[0].text, "Storage is read-only");
    }
}
