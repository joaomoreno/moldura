use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Datelike, Timelike, Utc};
use futures_core::Stream;
use moldura_core::{PhotoMeta, SortOrder};
use tokio::sync::mpsc;
use tracing::{error, warn};

use crate::server::WebState;

const CHUNK_SIZE: usize = 64 * 1024;
const CHANNEL_CAPACITY: usize = 4;
const SINGLE_PASS_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

const LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const ZIP64_EOCD_LOCATOR_SIG: u32 = 0x0706_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_EXTRA_TAG: u16 = 0x0001;
const FLAG_UTF8: u16 = 0x0800;

pub fn router() -> Router<WebState> {
    Router::new().route("/api/export.zip", get(export_zip))
}

async fn export_zip(State(state): State<WebState>, method: Method) -> Response {
    let date_str = Utc::now().format("%Y-%m-%d").to_string();
    let disposition = format!("attachment; filename=\"moldura-photos-{date_str}.zip\"");

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(val) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }

    if method == Method::HEAD {
        return (StatusCode::OK, headers).into_response();
    }

    let photos = match state.storage.list_photos(SortOrder::OldestFirst) {
        Ok(list) => list,
        Err(err) => {
            error!(error = %err, "failed to list photos for export");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let (tx, rx) = mpsc::channel::<Result<Bytes, io::Error>>(CHANNEL_CAPACITY);
    let paths = state.paths.clone();

    tokio::task::spawn_blocking(move || {
        stream_zip64_photos(&paths, photos, tx);
    });

    let body = Body::from_stream(MpscBytesStream(rx));
    (StatusCode::OK, headers, body).into_response()
}

struct MpscBytesStream(mpsc::Receiver<Result<Bytes, io::Error>>);

impl Stream for MpscBytesStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

struct CentralDirRecord {
    filename: String,
    dos_time: u16,
    dos_date: u16,
    crc32: u32,
    size: u64,
    local_header_offset: u64,
}

struct ZipChunkEmitter {
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
    buf: Vec<u8>,
    bytes_written: u64,
}

impl ZipChunkEmitter {
    fn new(tx: mpsc::Sender<Result<Bytes, io::Error>>) -> Self {
        Self {
            tx,
            buf: Vec::with_capacity(CHUNK_SIZE),
            bytes_written: 0,
        }
    }

    fn write_all(&mut self, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let space = CHUNK_SIZE - self.buf.len();
            let take = space.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            self.bytes_written = self.bytes_written.saturating_add(take as u64);
            data = &data[take..];

            if self.buf.len() == CHUNK_SIZE && !self.flush_buf() {
                return false;
            }
        }
        true
    }

    fn flush_buf(&mut self) -> bool {
        if self.buf.is_empty() {
            return true;
        }
        let chunk = Bytes::copy_from_slice(&self.buf);
        self.buf.clear();
        self.tx.blocking_send(Ok(chunk)).is_ok()
    }
}

fn stream_zip64_photos(
    paths: &moldura_core::MolduraPaths,
    photos: Vec<PhotoMeta>,
    tx: mpsc::Sender<Result<Bytes, io::Error>>,
) {
    let mut emitter = ZipChunkEmitter::new(tx.clone());
    let mut central_dir = Vec::with_capacity(photos.len());
    let mut reusable_file_buf = Vec::new();
    let mut scratch = vec![0u8; CHUNK_SIZE];

    for meta in photos {
        let photo_path: PathBuf = paths.photo_path(&meta.filename);
        let mut file = match File::open(&photo_path) {
            Ok(f) => f,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn!(path = %photo_path.display(), error = %err, "skipping unreadable photo during export");
                continue;
            }
        };

        let file_len = match file.metadata() {
            Ok(m) => m.len(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn!(path = %photo_path.display(), error = %err, "skipping photo without metadata during export");
                continue;
            }
        };

        let (dos_time, dos_date) = datetime_to_dos(meta.taken_at);
        let offset = emitter.bytes_written;

        if file_len <= SINGLE_PASS_LIMIT_BYTES {
            reusable_file_buf.clear();
            if let Err(err) = file.read_to_end(&mut reusable_file_buf) {
                if err.kind() == io::ErrorKind::NotFound {
                    continue;
                }
                warn!(path = %photo_path.display(), error = %err, "skipping photo on read error");
                continue;
            }
            let size = reusable_file_buf.len() as u64;
            let crc = crc32_ieee(&reusable_file_buf);

            if !write_local_file_header(&mut emitter, &meta.filename, dos_time, dos_date, crc, size)
            {
                return;
            }
            if !emitter.write_all(&reusable_file_buf) {
                return;
            }

            central_dir.push(CentralDirRecord {
                filename: meta.filename,
                dos_time,
                dos_date,
                crc32: crc,
                size,
                local_header_offset: offset,
            });
        } else {
            let Ok((size, crc)) = compute_file_crc_and_size(&mut file, &mut scratch) else {
                continue;
            };
            if file.seek(SeekFrom::Start(0)).is_err() {
                continue;
            }
            if !write_local_file_header(&mut emitter, &meta.filename, dos_time, dos_date, crc, size)
            {
                return;
            }
            let mut remaining = size;
            while remaining > 0 {
                let to_read = (remaining as usize).min(scratch.len());
                match file.read(&mut scratch[..to_read]) {
                    Ok(0) => {
                        // File truncated mid-stream; pad remaining bytes with zeros to keep ZIP valid.
                        let zeros = vec![0u8; to_read];
                        if !emitter.write_all(&zeros) {
                            return;
                        }
                        remaining -= to_read as u64;
                    }
                    Ok(n) => {
                        if !emitter.write_all(&scratch[..n]) {
                            return;
                        }
                        remaining -= n as u64;
                    }
                    Err(err) => {
                        let _ = tx.blocking_send(Err(err));
                        return;
                    }
                }
            }

            central_dir.push(CentralDirRecord {
                filename: meta.filename,
                dos_time,
                dos_date,
                crc32: crc,
                size,
                local_header_offset: offset,
            });
        }
    }

    let cd_offset = emitter.bytes_written;
    for rec in &central_dir {
        if !write_central_dir_header(&mut emitter, rec) {
            return;
        }
    }
    let cd_size = emitter.bytes_written.saturating_sub(cd_offset);

    if !write_zip64_eocd_and_locator(&mut emitter, central_dir.len() as u64, cd_size, cd_offset) {
        return;
    }

    let _ = emitter.flush_buf();
}

fn compute_file_crc_and_size(file: &mut File, scratch: &mut [u8]) -> io::Result<(u64, u32)> {
    let mut size = 0u64;
    let mut crc = 0xFFFF_FFFFu32;
    loop {
        let n = file.read(scratch)?;
        if n == 0 {
            break;
        }
        size = size.saturating_add(n as u64);
        crc = crc32_update(crc, &scratch[..n]);
    }
    Ok((size, !crc))
}

fn write_local_file_header(
    emitter: &mut ZipChunkEmitter,
    filename: &str,
    dos_time: u16,
    dos_date: u16,
    crc: u32,
    size: u64,
) -> bool {
    let need_zip64 = size >= u32::MAX as u64;
    let version_needed: u16 = if need_zip64 { 45 } else { 20 };
    let size_32 = if need_zip64 { u32::MAX } else { size as u32 };
    let extra_len: u16 = if need_zip64 { 20 } else { 0 };
    let name_bytes = filename.as_bytes();

    let mut hdr = Vec::with_capacity(30 + name_bytes.len() + extra_len as usize);
    hdr.extend_from_slice(&LOCAL_FILE_HEADER_SIG.to_le_bytes());
    hdr.extend_from_slice(&version_needed.to_le_bytes());
    hdr.extend_from_slice(&FLAG_UTF8.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes()); // Store (no compression)
    hdr.extend_from_slice(&dos_time.to_le_bytes());
    hdr.extend_from_slice(&dos_date.to_le_bytes());
    hdr.extend_from_slice(&crc.to_le_bytes());
    hdr.extend_from_slice(&size_32.to_le_bytes()); // compressed
    hdr.extend_from_slice(&size_32.to_le_bytes()); // uncompressed
    hdr.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    hdr.extend_from_slice(&extra_len.to_le_bytes());
    hdr.extend_from_slice(name_bytes);

    if need_zip64 {
        hdr.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        hdr.extend_from_slice(&16u16.to_le_bytes());
        hdr.extend_from_slice(&size.to_le_bytes());
        hdr.extend_from_slice(&size.to_le_bytes());
    }

    emitter.write_all(&hdr)
}

fn write_central_dir_header(emitter: &mut ZipChunkEmitter, rec: &CentralDirRecord) -> bool {
    let need_size64 = rec.size >= u32::MAX as u64;
    let need_offset64 = rec.local_header_offset >= u32::MAX as u64;
    let need_zip64 = need_size64 || need_offset64;

    let mut extra_payload = Vec::new();
    if need_size64 {
        extra_payload.extend_from_slice(&rec.size.to_le_bytes());
        extra_payload.extend_from_slice(&rec.size.to_le_bytes());
    }
    if need_offset64 {
        extra_payload.extend_from_slice(&rec.local_header_offset.to_le_bytes());
    }

    let extra_len: u16 = if extra_payload.is_empty() {
        0
    } else {
        (4 + extra_payload.len()) as u16
    };

    let version_made_by: u16 = (3u16 << 8) | 45u16;
    let version_needed: u16 = if need_zip64 { 45 } else { 20 };
    let size_32 = if need_size64 {
        u32::MAX
    } else {
        rec.size as u32
    };
    let offset_32 = if need_offset64 {
        u32::MAX
    } else {
        rec.local_header_offset as u32
    };
    let name_bytes = rec.filename.as_bytes();
    let external_attrs: u32 = 0o100_644u32 << 16;

    let mut hdr = Vec::with_capacity(46 + name_bytes.len() + extra_len as usize);
    hdr.extend_from_slice(&CENTRAL_DIR_HEADER_SIG.to_le_bytes());
    hdr.extend_from_slice(&version_made_by.to_le_bytes());
    hdr.extend_from_slice(&version_needed.to_le_bytes());
    hdr.extend_from_slice(&FLAG_UTF8.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes()); // Store
    hdr.extend_from_slice(&rec.dos_time.to_le_bytes());
    hdr.extend_from_slice(&rec.dos_date.to_le_bytes());
    hdr.extend_from_slice(&rec.crc32.to_le_bytes());
    hdr.extend_from_slice(&size_32.to_le_bytes());
    hdr.extend_from_slice(&size_32.to_le_bytes());
    hdr.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    hdr.extend_from_slice(&extra_len.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes()); // comment len
    hdr.extend_from_slice(&0u16.to_le_bytes()); // disk number
    hdr.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    hdr.extend_from_slice(&external_attrs.to_le_bytes());
    hdr.extend_from_slice(&offset_32.to_le_bytes());
    hdr.extend_from_slice(name_bytes);

    if !extra_payload.is_empty() {
        hdr.extend_from_slice(&ZIP64_EXTRA_TAG.to_le_bytes());
        hdr.extend_from_slice(&(extra_payload.len() as u16).to_le_bytes());
        hdr.extend_from_slice(&extra_payload);
    }

    emitter.write_all(&hdr)
}

fn write_zip64_eocd_and_locator(
    emitter: &mut ZipChunkEmitter,
    entry_count: u64,
    cd_size: u64,
    cd_offset: u64,
) -> bool {
    let zip64_eocd_offset = emitter.bytes_written;
    let mut buf = Vec::with_capacity(56 + 20 + 22);

    // ZIP64 End of Central Directory Record (56 bytes)
    buf.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
    buf.extend_from_slice(&44u64.to_le_bytes()); // size of remaining record
    buf.extend_from_slice(&((3u16 << 8) | 45u16).to_le_bytes()); // version made by
    buf.extend_from_slice(&45u16.to_le_bytes()); // version needed
    buf.extend_from_slice(&0u32.to_le_bytes()); // disk number
    buf.extend_from_slice(&0u32.to_le_bytes()); // disk with CD
    buf.extend_from_slice(&entry_count.to_le_bytes());
    buf.extend_from_slice(&entry_count.to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_offset.to_le_bytes());

    // ZIP64 End of Central Directory Locator (20 bytes)
    buf.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIG.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // disk with zip64 EOCD
    buf.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes()); // total disks

    // Standard End of Central Directory Record (22 bytes)
    let count_16 = entry_count.min(u16::MAX as u64) as u16;
    let cd_size_32 = cd_size.min(u32::MAX as u64) as u32;
    let cd_offset_32 = cd_offset.min(u32::MAX as u64) as u32;

    buf.extend_from_slice(&EOCD_SIG.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // disk number
    buf.extend_from_slice(&0u16.to_le_bytes()); // disk with CD
    buf.extend_from_slice(&count_16.to_le_bytes());
    buf.extend_from_slice(&count_16.to_le_bytes());
    buf.extend_from_slice(&cd_size_32.to_le_bytes());
    buf.extend_from_slice(&cd_offset_32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

    emitter.write_all(&buf)
}

fn datetime_to_dos(dt: DateTime<Utc>) -> (u16, u16) {
    let year = (dt.year() - 1980).clamp(0, 127) as u16;
    let month = dt.month() as u16;
    let day = dt.day() as u16;
    let dos_date = (year << 9) | (month << 5) | day;

    let hour = dt.hour() as u16;
    let minute = dt.minute() as u16;
    let sec_half = (dt.second() / 2) as u16;
    let dos_time = (hour << 11) | (minute << 5) | sec_half;
    (dos_time, dos_date)
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    crc
}

fn crc32_ieee(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, data)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};
    use std::sync::Arc;
    use std::time::Instant;

    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request, StatusCode};
    use chrono::TimeZone;
    use moldura_core::{format_photo_filename, MolduraPaths, PhotoId, PhotoStorage};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;
    use tower::ServiceExt;
    use zip::ZipArchive;

    use super::*;
    use crate::server::build_router;

    struct ExportTestApp {
        _tmp: TempDir,
        state: WebState,
    }

    impl ExportTestApp {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
            let storage = Arc::new(PhotoStorage::new(paths.clone()));
            storage.ensure_dirs().unwrap();
            let writer_lock = Arc::new(storage.acquire_writer_lock().unwrap());
            storage.recover_and_cleanup(&writer_lock).unwrap();

            let state = WebState {
                storage,
                writer_lock,
                paths,
                upload_semaphore: Arc::new(Semaphore::new(1)),
                started_at: Instant::now(),
                hostname: "export-test".to_owned(),
            };
            Self { _tmp: tmp, state }
        }
    }

    fn base_valid_jpeg() -> &'static [u8] {
        static JPEG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        JPEG.get_or_init(|| {
            let img = image::RgbImage::new(2, 2);
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
            buf.into_inner()
        })
    }

    fn fake_jpeg(tag: u32) -> Vec<u8> {
        let base = base_valid_jpeg();
        // Insert a COM marker (FF FE, length 6, 4-byte tag) right after SOI (FF D8).
        let mut bytes = Vec::with_capacity(base.len() + 8);
        bytes.extend_from_slice(&base[..2]);
        bytes.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x06]);
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&base[2..]);
        bytes
    }

    #[tokio::test]
    async fn head_export_zip_returns_headers_without_body() {
        let app = ExportTestApp::new();
        let router = build_router(app.state.clone());

        let res = router
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .method(Method::HEAD)
                    .uri("/api/export.zip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/zip"
        );
        let disp = res
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disp.starts_with("attachment; filename=\"moldura-photos-"));
        assert!(disp.ends_with(".zip\""));
    }

    #[tokio::test]
    async fn streams_valid_store_only_zip64_for_1000_photos_with_mtime() {
        let app = ExportTestApp::new();
        let base_ts = Utc.with_ymd_and_hms(2024, 6, 15, 14, 30, 20).unwrap();

        let mut expected = Vec::with_capacity(1000);
        for i in 0..1000u32 {
            let payload = fake_jpeg(i);
            let id = PhotoId::from_content(&payload);
            let taken_at = base_ts + chrono::Duration::seconds((i as i64) * 2);
            let filename = format_photo_filename(taken_at, &id);
            app.state
                .storage
                .commit_photo(&app.state.writer_lock, &filename, &payload, &payload)
                .unwrap();
            expected.push((filename, payload, taken_at));
        }

        let router = build_router(app.state.clone());
        let res = router
            .oneshot(
                Request::builder()
                    .header("host", "localhost")
                    .uri("/api/export.zip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let zip_bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        assert_eq!(archive.len(), 1000);

        for (idx, (filename, payload, taken_at)) in expected.iter().enumerate() {
            let mut entry = archive.by_index(idx).unwrap();
            assert_eq!(entry.name(), filename);
            assert_eq!(entry.compression(), zip::CompressionMethod::Stored);

            let mtime = entry.last_modified().unwrap();
            assert_eq!(i32::from(mtime.year()), taken_at.year());
            assert_eq!(mtime.month() as u32, taken_at.month());
            assert_eq!(mtime.day() as u32, taken_at.day());
            assert_eq!(mtime.hour() as u32, taken_at.hour());
            assert_eq!(mtime.minute() as u32, taken_at.minute());

            let mut actual = Vec::new();
            entry.read_to_end(&mut actual).unwrap();
            assert_eq!(&actual, payload);
        }
    }

    #[tokio::test]
    async fn skips_photo_deleted_mid_stream() {
        let app = ExportTestApp::new();
        let p1 = fake_jpeg(1);
        let p2 = fake_jpeg(2);
        let f1 = format_photo_filename(
            Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap(),
            &PhotoId::from_content(&p1),
        );
        let f2 = format_photo_filename(
            Utc.with_ymd_and_hms(2024, 1, 1, 0, 1, 0).unwrap(),
            &PhotoId::from_content(&p2),
        );

        app.state
            .storage
            .commit_photo(&app.state.writer_lock, &f1, &p1, &p1)
            .unwrap();
        app.state
            .storage
            .commit_photo(&app.state.writer_lock, &f2, &p2, &p2)
            .unwrap();

        let photos = app
            .state
            .storage
            .list_photos(SortOrder::OldestFirst)
            .unwrap();
        assert_eq!(photos.len(), 2);

        // Simulate f1 deleted on disk after listing / before streaming.
        std::fs::remove_file(app.state.paths.photo_path(&f1)).unwrap();

        let (tx, mut rx) = mpsc::channel(8);
        let paths = app.state.paths.clone();
        tokio::task::spawn_blocking(move || {
            stream_zip64_photos(&paths, photos, tx);
        });
        let mut zip_bytes = Vec::new();
        while let Some(chunk) = rx.recv().await {
            zip_bytes.extend_from_slice(&chunk.unwrap());
        }

        let mut archive = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        assert_eq!(archive.len(), 1);
        let entry = archive.by_index(0).unwrap();
        assert_eq!(entry.name(), f2);
    }
}
