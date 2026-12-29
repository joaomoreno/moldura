use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;
use moldura_image::{process_bytes, TargetSize, TimeHints};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WasmProcessedPhoto {
    id: String,
    taken_at: String,
    width: u32,
    height: u32,
    photo_jpeg: Vec<u8>,
    thumb_jpeg: Vec<u8>,
}

#[wasm_bindgen]
impl WasmProcessedPhoto {
    #[wasm_bindgen(getter)]
    pub fn id(&self) -> String {
        self.id.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn taken_at(&self) -> String {
        self.taken_at.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Consumes and returns the display-sized baseline JPEG bytes.
    pub fn take_photo_jpeg(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.photo_jpeg)
    }

    /// Consumes and returns the 320x320 square thumbnail JPEG bytes.
    pub fn take_thumb_jpeg(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.thumb_jpeg)
    }
}

fn ms_to_utc(ms: Option<f64>) -> Option<DateTime<Utc>> {
    let val = ms?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    Utc.timestamp_millis_opt(val.round() as i64).single()
}

/// Decodes, color-manages, orients, resizes, and encodes raw uploaded photo bytes
/// in the browser using the exact same Rust pipeline as `moldura-web`.
#[wasm_bindgen]
pub fn process_photo(
    bytes: &[u8],
    target_width: u32,
    target_height: u32,
    last_modified_ms: Option<f64>,
    client_now_ms: Option<f64>,
    timezone: &str,
) -> Result<WasmProcessedPhoto, JsValue> {
    let tz: Tz = timezone.trim().parse().unwrap_or(chrono_tz::UTC);
    let target = TargetSize {
        width: target_width.max(1),
        height: target_height.max(1),
    };
    let hints = TimeHints {
        last_modified: ms_to_utc(last_modified_ms),
        client_now: ms_to_utc(client_now_ms),
        server_time_synced: false,
        timezone: tz,
    };

    let processed =
        process_bytes(bytes, target, hints).map_err(|err| JsValue::from_str(&err.to_string()))?;

    Ok(WasmProcessedPhoto {
        id: processed.id,
        taken_at: processed
            .taken_at
            .to_rfc3339_opts(SecondsFormat::Secs, true),
        width: processed.width,
        height: processed.height,
        photo_jpeg: processed.photo_jpeg,
        thumb_jpeg: processed.thumb_jpeg,
    })
}
