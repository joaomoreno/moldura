#![no_main]

use std::io::Write;
use std::sync::OnceLock;

use chrono_tz::UTC;
use libfuzzer_sys::fuzz_target;
use moldura_core::{DisplayInfo, PhotoId};
use moldura_web::processor::{process_upload, TimeHints};
use tempfile::NamedTempFile;

static DISPLAY: OnceLock<DisplayInfo> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let target = *DISPLAY.get_or_init(DisplayInfo::default);
    let Ok(mut tmp) = NamedTempFile::new() else {
        return;
    };
    if tmp.write_all(data).is_err() || tmp.flush().is_err() {
        return;
    }

    let hints = TimeHints {
        last_modified: None,
        client_now: None,
        server_time_synced: false,
        timezone: UTC,
    };

    let id = PhotoId::from_content(data);
    let _ = process_upload(tmp.path(), id, target, hints);
});
