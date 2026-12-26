use std::fs;
use std::io::Cursor;

use image::{Rgb, RgbImage};
use moldura_core::storage::has_space_for_stats;
use moldura_core::{AppConfig, CoreError, MolduraPaths, PhotoStorage, SortOrder, StorageStats};

fn encode_test_jpeg(width: u32, height: u32, color: Rgb<u8>) -> Vec<u8> {
    let mut img = RgbImage::new(width, height);
    for px in img.pixels_mut() {
        *px = color;
    }
    let mut out = Cursor::new(Vec::new());
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    enc.encode_image(&img).expect("encode jpeg");
    out.into_inner()
}

#[test]
fn recovers_from_mid_upload_crash_orphan_thumbs_and_corrupt_config() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
    let storage = PhotoStorage::new(paths.clone());
    storage.ensure_dirs().expect("ensure dirs");

    // 1. Commit one valid photo before the simulated crash.
    let valid_filename = "20260101T120000Z_abcdef123456.jpg";
    let photo_bytes = encode_test_jpeg(640, 480, Rgb([10, 80, 160]));
    let thumb_bytes = encode_test_jpeg(320, 320, Rgb([10, 80, 160]));
    {
        let lock = storage.acquire_writer_lock().expect("acquire writer lock");
        storage
            .commit_photo(&lock, valid_filename, &photo_bytes, &thumb_bytes)
            .expect("commit valid photo");
    }

    // 2. Simulate mid-upload crash:
    //    - leftover .tmp/*.part and staging files
    //    - orphan thumbnail in thumbs/ with no matching photos/ file
    //    - corrupt (truncated) config.json
    fs::write(paths.tmp_dir().join("upload-1.part"), b"partial-jpeg-data")
        .expect("write .tmp .part");
    fs::write(paths.tmp_dir().join(".photo.tmp"), b"partial-staged")
        .expect("write .tmp staging file");

    let orphan_thumb = paths.thumbs_dir().join("20260102T000000Z_deadbeef0000.jpg");
    fs::write(&orphan_thumb, &thumb_bytes).expect("write orphan thumb");

    fs::write(
        paths.config_file(),
        b"{\"slideshow_interval_secs\": 15, \"sort_",
    )
    .expect("write truncated config.json");

    // 3. Restart & run recovery as moldura-web would on boot.
    let recovered_storage = PhotoStorage::new(paths.clone());
    let lock = recovered_storage
        .acquire_writer_lock()
        .expect("acquire writer lock after restart");
    let report = recovered_storage
        .recover_and_cleanup(&lock)
        .expect("recover_and_cleanup");

    assert_eq!(report.removed_tmp_files, 2);
    assert_eq!(report.removed_orphan_thumbs, 1);
    assert_eq!(report.photos_missing_thumbs, 0);

    // .tmp/ must be completely empty.
    assert_eq!(
        fs::read_dir(paths.tmp_dir()).expect("read tmp_dir").count(),
        0
    );
    // Orphan thumb must be removed.
    assert!(!orphan_thumb.exists());
    // Valid photo & its thumb must remain intact.
    assert!(paths.photos_dir().join(valid_filename).exists());
    assert!(paths.thumbs_dir().join(valid_filename).exists());

    let listed = recovered_storage
        .list_photos(SortOrder::NewestFirst)
        .expect("list photos");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id.as_str(), "abcdef123456");

    // Corrupt config.json must fall back cleanly to valid defaults.
    let cfg = recovered_storage.load_config().expect("load_config");
    assert_eq!(cfg, AppConfig::default());
}

#[test]
fn single_writer_lock_protects_inflight_upload_from_second_instance() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));

    // Writer (moldura-web) holds the lock and has an in-flight .part file.
    let web_storage = PhotoStorage::new(paths.clone());
    web_storage.ensure_dirs().expect("ensure dirs");
    let web_lock = web_storage
        .acquire_writer_lock()
        .expect("web acquires writer lock");
    let inflight_part = paths.tmp_dir().join("inflight-upload.part");
    fs::write(&inflight_part, b"in-flight-bytes").expect("write inflight .part");

    // Second storage instance (e.g. restarted display or second writer) tries to acquire lock.
    let second_storage = PhotoStorage::new(paths.clone());
    let second_err = second_storage
        .acquire_writer_lock()
        .expect_err("second writer must not acquire lock while web holds it");
    let core_err = second_err
        .downcast_ref::<CoreError>()
        .expect("CoreError::WriterLockHeld");
    assert!(matches!(core_err, CoreError::WriterLockHeld));

    // In-flight .part was NOT wiped because second instance could not run recover_and_cleanup.
    assert!(inflight_part.exists());

    // Original writer completes the upload cleanly.
    let filename = "20260103T080000Z_112233445566.jpg";
    let photo_bytes = encode_test_jpeg(400, 300, Rgb([90, 90, 90]));
    let thumb_bytes = encode_test_jpeg(320, 320, Rgb([90, 90, 90]));
    let meta = web_storage
        .commit_photo(&web_lock, filename, &photo_bytes, &thumb_bytes)
        .expect("in-flight upload commits");
    assert_eq!(meta.id.as_str(), "112233445566");

    let _ = fs::remove_file(&inflight_part);
}

#[test]
fn full_disk_rejects_upload_headroom_while_save_config_succeeds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
    let storage = PhotoStorage::new(paths);
    storage.ensure_dirs().expect("ensure dirs");
    let lock = storage.acquire_writer_lock().expect("acquire writer lock");

    // Simulate a full disk via injected StorageStats (only 200 MiB free on a 4 GiB volume;
    // headroom requires max(5% of 4 GiB = 204.8 MiB, 256 MiB) = 256 MiB).
    let full_stats = StorageStats {
        total_bytes: 4 * 1024 * 1024 * 1024,
        free_bytes: 200 * 1024 * 1024,
    };
    let incoming_upload_limit = 50 * 1024 * 1024;
    assert!(
        !has_space_for_stats(full_stats, incoming_upload_limit),
        "upload must be rejected when below headroom threshold (\"storage full\")"
    );

    // Config writes must still succeed.
    let cfg = AppConfig {
        slideshow_interval_secs: 25,
        ..Default::default()
    };
    storage
        .save_config(&lock, &cfg)
        .expect("save_config succeeds");
    assert_eq!(
        storage
            .load_config()
            .expect("load_config")
            .slideshow_interval_secs,
        25
    );
}

#[test]
fn recovery_never_deletes_valid_photo_missing_thumb() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
    let storage = PhotoStorage::new(paths.clone());
    storage.ensure_dirs().expect("ensure dirs");
    let lock = storage.acquire_writer_lock().expect("acquire writer lock");

    let filename = "20260104T100000Z_fedcba654321.jpg";
    let photo_bytes = encode_test_jpeg(320, 240, Rgb([200, 150, 100]));
    fs::write(paths.photos_dir().join(filename), &photo_bytes).expect("write photo without thumb");

    let report = storage
        .recover_and_cleanup(&lock)
        .expect("recover_and_cleanup");
    assert_eq!(report.photos_missing_thumbs, 1);
    assert!(paths.photos_dir().join(filename).exists());
    let photos = storage.list_photos(SortOrder::NewestFirst).expect("list");
    assert_eq!(photos.len(), 1);
}
