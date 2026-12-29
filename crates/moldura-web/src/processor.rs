use std::path::Path;

use chrono::{DateTime, Utc};
use moldura_core::{DisplayInfo, PhotoId};
pub use moldura_image::{
    validate_preprocessed_jpeg, ProcessError, TargetSize, TimeHints, MAX_FILE_BYTES, MAX_PIXELS,
    PHOTO_JPEG_QUALITY, THUMB_JPEG_QUALITY, THUMB_SIZE,
};

#[derive(Debug, Clone)]
pub struct ProcessedPhoto {
    pub id: PhotoId,
    pub filename: String,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub photo_jpeg: Vec<u8>,
    pub thumb_jpeg: Vec<u8>,
}

/// Validates, decodes, color-manages, orients, resizes, and encodes an uploaded
/// photo into a display-sized baseline JPEG and a 320x320 square thumbnail.
pub fn process_upload(
    source: &Path,
    id: PhotoId,
    target: DisplayInfo,
    hints: TimeHints,
) -> Result<ProcessedPhoto, ProcessError> {
    let processed = moldura_image::process_file(
        source,
        id.as_str().to_owned(),
        TargetSize {
            width: target.width,
            height: target.height,
        },
        hints,
    )?;

    Ok(ProcessedPhoto {
        id,
        filename: processed.filename,
        taken_at: processed.taken_at,
        width: processed.width,
        height: processed.height,
        photo_jpeg: processed.photo_jpeg,
        thumb_jpeg: processed.thumb_jpeg,
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use image::{ImageFormat, Rgb, RgbImage};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn process_upload_delegates_to_moldura_image() {
        let dir = tempdir().unwrap();
        let img = RgbImage::from_pixel(1200, 900, Rgb([20, 140, 220]));
        let mut jpeg = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        let path = dir.path().join("sample.jpg");
        std::fs::write(&path, &jpeg).unwrap();

        let id = PhotoId::from_content(&jpeg);
        let hints = TimeHints {
            last_modified: Some(Utc.with_ymd_and_hms(2025, 4, 5, 6, 7, 8).unwrap()),
            client_now: None,
            server_time_synced: true,
            timezone: chrono_tz::UTC,
        };
        let target = DisplayInfo {
            width: 800,
            height: 480,
            rotation_deg: 0,
        };

        let out = process_upload(&path, id.clone(), target, hints).unwrap();
        assert_eq!(out.id, id);
        assert_eq!(out.width, 640);
        assert_eq!(out.height, 480);
        assert_eq!(
            out.taken_at,
            Utc.with_ymd_and_hms(2025, 4, 5, 6, 7, 8).unwrap()
        );
        let (pw, ph) = validate_preprocessed_jpeg(&out.photo_jpeg, 2 * 1024 * 1024, 800, 480)
            .expect("valid photo jpeg");
        assert_eq!((pw, ph), (640, 480));
        let (tw, th) =
            validate_preprocessed_jpeg(&out.thumb_jpeg, 512 * 1024, THUMB_SIZE, THUMB_SIZE)
                .expect("valid thumb jpeg");
        assert_eq!((tw, th), (THUMB_SIZE, THUMB_SIZE));
    }
}
