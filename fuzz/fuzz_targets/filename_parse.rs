#![no_main]

use libfuzzer_sys::fuzz_target;
use moldura_core::{parse_photo_filename, PhotoId};

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = PhotoId::parse(text);
        let _ = parse_photo_filename(text);
    }
});
