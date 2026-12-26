use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use tracing::warn;

use crate::types::{parse_photo_filename, PhotoId, PhotoMeta, SortOrder};

/// Maximum number of JPEG markers to scan before giving up on a malformed file.
const MAX_JPEG_MARKERS: usize = 1024;

#[derive(Debug, Default)]
pub struct PhotoIndex {
    by_id: HashMap<PhotoId, PhotoMeta>,
    sorted_asc: Vec<PhotoMeta>,
}

impl PhotoIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Refreshes the index from `photos_dir`.
    ///
    /// Only filenames not already present in the index have their JPEG SOF
    /// header read for `width` and `height`. Removed files are dropped.
    pub fn refresh(&mut self, photos_dir: &Path) -> Result<()> {
        if !photos_dir.exists() {
            self.by_id.clear();
            self.sorted_asc.clear();
            return Ok(());
        }

        // Key existing entries by filename so we can reuse cached dimensions
        // without reopening already-indexed immutable photo files.
        let mut prev_by_filename: HashMap<String, PhotoMeta> = self
            .by_id
            .drain()
            .map(|(_, meta)| (meta.filename.clone(), meta))
            .collect();

        for entry_res in std::fs::read_dir(photos_dir)? {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    warn!(error = %err, "failed to read directory entry in photos dir");
                    continue;
                }
            };

            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                warn!(?name_os, "skipping non-UTF8 filename in photos dir");
                continue;
            };

            if is_ignored_filename(name) {
                continue;
            }

            let path = entry.path();
            let is_file = entry
                .file_type()
                .map(|ft| ft.is_file() || (ft.is_symlink() && path.is_file()))
                .unwrap_or(false);
            if !is_file {
                continue;
            }

            if let Some(existing) = prev_by_filename.remove(name) {
                self.by_id.insert(existing.id.clone(), existing);
                continue;
            }

            let (taken_at, id) = match parse_photo_filename(name) {
                Ok(parsed) => parsed,
                Err(err) => {
                    warn!(filename = %name, error = %err, "skipping malformed photo filename");
                    continue;
                }
            };

            let (width, height) = match read_jpeg_dimensions_from_path(&path) {
                Some(dims) => dims,
                None => {
                    warn!(filename = %name, "skipping photo with unreadable or corrupt JPEG header");
                    continue;
                }
            };

            let meta = PhotoMeta {
                id: id.clone(),
                filename: name.to_owned(),
                taken_at,
                width,
                height,
            };
            self.by_id.insert(id, meta);
        }

        self.rebuild_sorted();
        Ok(())
    }

    pub fn find_by_id(&self, id: &PhotoId) -> Option<PhotoMeta> {
        self.by_id.get(id).cloned()
    }

    pub fn list(&self, order: SortOrder) -> Vec<PhotoMeta> {
        match order {
            SortOrder::NewestFirst => self.sorted_asc.iter().rev().cloned().collect(),
            SortOrder::OldestFirst | SortOrder::Shuffle => self.sorted_asc.clone(),
        }
    }

    pub(crate) fn insert(&mut self, meta: PhotoMeta) {
        self.by_id.insert(meta.id.clone(), meta);
        self.rebuild_sorted();
    }

    pub(crate) fn remove(&mut self, id: &PhotoId) -> Option<PhotoMeta> {
        let removed = self.by_id.remove(id);
        if removed.is_some() {
            self.rebuild_sorted();
        }
        removed
    }

    fn rebuild_sorted(&mut self) {
        self.sorted_asc = self.by_id.values().cloned().collect();
        self.sorted_asc.sort_by(|a, b| {
            a.taken_at
                .cmp(&b.taken_at)
                .then_with(|| a.filename.cmp(&b.filename))
        });
    }
}

pub(crate) fn is_ignored_filename(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".part") || name.ends_with(".tmp")
}

fn read_jpeg_dimensions_from_path(path: &Path) -> Option<(u32, u32)> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    parse_jpeg_dimensions(&mut reader)
}

pub(crate) fn parse_jpeg_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut cursor = std::io::Cursor::new(bytes);
    parse_jpeg_dimensions(&mut cursor)
}

/// Parses `(width, height)` from a JPEG stream's Start Of Frame (SOF) marker.
///
/// Skips non-SOF segments (such as EXIF/APP1 or ICC/APP2) via `Seek` so only
/// marker headers are read.
pub fn parse_jpeg_dimensions<R: Read + Seek>(reader: &mut R) -> Option<(u32, u32)> {
    let mut soi = [0u8; 2];
    reader.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }

    for _ in 0..MAX_JPEG_MARKERS {
        let marker = next_jpeg_marker(reader)?;
        match marker {
            // EOI or SOS (entropy-coded scan data follows): no SOF found before scan.
            0xD9 | 0xDA => return None,
            // Standalone markers without a length field.
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            // SOF markers (excluding DHT=0xC4, JPG=0xC8, DAC=0xCC).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                let mut len_buf = [0u8; 2];
                reader.read_exact(&mut len_buf).ok()?;
                let seg_len = u16::from_be_bytes(len_buf);
                if seg_len < 7 {
                    return None;
                }
                let mut sof_hdr = [0u8; 5];
                reader.read_exact(&mut sof_hdr).ok()?;
                let height = u16::from_be_bytes([sof_hdr[1], sof_hdr[2]]) as u32;
                let width = u16::from_be_bytes([sof_hdr[3], sof_hdr[4]]) as u32;
                if width == 0 || height == 0 {
                    return None;
                }
                return Some((width, height));
            }
            // All other variable-length marker segments: skip payload.
            _ => {
                let mut len_buf = [0u8; 2];
                reader.read_exact(&mut len_buf).ok()?;
                let seg_len = u16::from_be_bytes(len_buf);
                if seg_len < 2 {
                    return None;
                }
                let skip = (seg_len - 2) as i64;
                reader.seek(SeekFrom::Current(skip)).ok()?;
            }
        }
    }

    None
}

fn next_jpeg_marker<R: Read>(reader: &mut R) -> Option<u8> {
    let mut byte = [0u8; 1];
    // Scan for 0xFF prefix.
    loop {
        reader.read_exact(&mut byte).ok()?;
        if byte[0] == 0xFF {
            break;
        }
    }
    // Skip any fill 0xFF bytes.
    loop {
        reader.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            return Some(byte[0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chrono::{TimeZone as _, Utc};
    use tempfile::tempdir;

    use super::*;
    use crate::types::format_photo_filename;

    /// Builds a minimal valid JPEG with an APP1 segment and SOF0 dimensions.
    fn make_test_jpeg(width: u16, height: u16, sof_marker: u8) -> Vec<u8> {
        let mut buf = Vec::new();
        // SOI
        buf.extend_from_slice(&[0xFF, 0xD8]);
        // APP1 segment (payload = 4 bytes, total length = 6)
        buf.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x06, b'E', b'x', b'i', b'f']);
        // SOF segment (length = 11: 2 len + 1 precision + 2 height + 2 width + 1 components + 3 comp)
        buf.extend_from_slice(&[0xFF, sof_marker, 0x00, 0x0B, 8]);
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&[1, 1, 0x11, 0]);
        // SOS + EOI
        buf.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]);
        buf
    }

    #[test]
    fn parses_sof0_and_sof2_dimensions() {
        let baseline = make_test_jpeg(1920, 1080, 0xC0);
        assert_eq!(
            parse_jpeg_dimensions_from_bytes(&baseline),
            Some((1920, 1080))
        );

        let progressive = make_test_jpeg(800, 1200, 0xC2);
        assert_eq!(
            parse_jpeg_dimensions_from_bytes(&progressive),
            Some((800, 1200))
        );
    }

    #[test]
    fn rejects_corrupt_or_non_jpeg_headers() {
        assert_eq!(parse_jpeg_dimensions_from_bytes(b""), None);
        assert_eq!(parse_jpeg_dimensions_from_bytes(b"PNG\r\n"), None);
        assert_eq!(
            parse_jpeg_dimensions_from_bytes(&[0xFF, 0xD8, 0xFF, 0xD9]),
            None
        );
        let zero_dim = make_test_jpeg(0, 100, 0xC0);
        assert_eq!(parse_jpeg_dimensions_from_bytes(&zero_dim), None);
    }

    #[test]
    fn index_refresh_caches_dimensions_and_ignores_temp_and_corrupt_files() {
        let dir = tempdir().unwrap();
        let photos_dir = dir.path();

        let id1 = PhotoId::from_content(b"photo1");
        let ts1 = Utc.with_ymd_and_hms(2025, 1, 10, 12, 0, 0).unwrap();
        let name1 = format_photo_filename(ts1, &id1);
        fs::write(photos_dir.join(&name1), make_test_jpeg(1600, 900, 0xC0)).unwrap();

        let id2 = PhotoId::from_content(b"photo2");
        let ts2 = Utc.with_ymd_and_hms(2025, 2, 10, 12, 0, 0).unwrap();
        let name2 = format_photo_filename(ts2, &id2);
        fs::write(photos_dir.join(&name2), make_test_jpeg(1080, 1920, 0xC2)).unwrap();

        // Ignored / malformed files
        fs::write(
            photos_dir.join(".hidden.jpg"),
            make_test_jpeg(100, 100, 0xC0),
        )
        .unwrap();
        fs::write(
            photos_dir.join("uploading.jpg.part"),
            make_test_jpeg(100, 100, 0xC0),
        )
        .unwrap();
        fs::write(
            photos_dir.join("temp.jpg.tmp"),
            make_test_jpeg(100, 100, 0xC0),
        )
        .unwrap();
        fs::write(
            photos_dir.join("not_a_photo_name.jpg"),
            make_test_jpeg(100, 100, 0xC0),
        )
        .unwrap();
        let corrupt_id = PhotoId::from_content(b"corrupt");
        let corrupt_name = format_photo_filename(ts1, &corrupt_id);
        fs::write(photos_dir.join(&corrupt_name), b"not a jpeg").unwrap();

        let mut index = PhotoIndex::new();
        index.refresh(photos_dir).unwrap();

        assert_eq!(index.len(), 2);
        let meta1 = index.find_by_id(&id1).unwrap();
        assert_eq!((meta1.width, meta1.height), (1600, 900));
        let meta2 = index.find_by_id(&id2).unwrap();
        assert_eq!((meta2.width, meta2.height), (1080, 1920));

        // Sort orders: Shuffle behaves as OldestFirst here.
        let desc = index.list(SortOrder::NewestFirst);
        assert_eq!(
            desc.iter().map(|m| &m.id).collect::<Vec<_>>(),
            vec![&id2, &id1]
        );
        let asc = index.list(SortOrder::OldestFirst);
        assert_eq!(
            asc.iter().map(|m| &m.id).collect::<Vec<_>>(),
            vec![&id1, &id2]
        );
        let shuffle = index.list(SortOrder::Shuffle);
        assert_eq!(shuffle, asc);

        // Overwrite name1 on disk with corrupt bytes; refresh must NOT re-read its header.
        fs::write(photos_dir.join(&name1), b"corrupted").unwrap();
        // Remove name2 from disk; refresh must drop it.
        fs::remove_file(photos_dir.join(&name2)).unwrap();

        index.refresh(photos_dir).unwrap();
        assert_eq!(index.len(), 1);
        assert_eq!(index.find_by_id(&id1).unwrap().width, 1600);
        assert!(index.find_by_id(&id2).is_none());
    }
}
