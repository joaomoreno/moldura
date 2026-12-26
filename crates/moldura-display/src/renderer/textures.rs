use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use glow::HasContext;
use lru::LruCache;
use moldura_core::PhotoId;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureKind {
    Full,
    Thumb,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextureKey {
    pub id: PhotoId,
    pub kind: TextureKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureBudgetConfig {
    pub full_max_count: usize,
    pub full_max_bytes: usize,
    pub thumb_max_count: usize,
    pub thumb_max_bytes: usize,
    pub uploads_per_frame: usize,
}

const MAX_PENDING_JOBS: usize = 48;
const DECODE_WORKERS: usize = 2;

impl Default for TextureBudgetConfig {
    fn default() -> Self {
        Self {
            full_max_count: 8,
            full_max_bytes: 96 * 1024 * 1024,
            thumb_max_count: 160,
            thumb_max_bytes: 64 * 1024 * 1024,
            uploads_per_frame: 6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureLookup {
    Ready {
        texture: glow::Texture,
        width: u32,
        height: u32,
    },
    Loading,
    Failed,
}

#[derive(Debug, Clone, Copy)]
pub struct CachedEntry<T> {
    pub texture: T,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

/// Pure-Rust LRU texture pool with both count and byte-budget eviction.
pub struct LruTexturePool<T> {
    config: TextureBudgetConfig,
    full: LruCache<PhotoId, CachedEntry<T>>,
    full_bytes: usize,
    thumb: LruCache<PhotoId, CachedEntry<T>>,
    thumb_bytes: usize,
}

impl<T> LruTexturePool<T> {
    pub fn new(config: TextureBudgetConfig) -> Self {
        let full_cap = NonZeroUsize::new(config.full_max_count.max(1)).unwrap();
        let thumb_cap = NonZeroUsize::new(config.thumb_max_count.max(1)).unwrap();
        Self {
            config,
            full: LruCache::new(full_cap),
            full_bytes: 0,
            thumb: LruCache::new(thumb_cap),
            thumb_bytes: 0,
        }
    }

    pub fn get(&mut self, key: &TextureKey) -> Option<&CachedEntry<T>> {
        match key.kind {
            TextureKind::Full => self.full.get(&key.id),
            TextureKind::Thumb => self.thumb.get(&key.id),
        }
    }

    pub fn insert(&mut self, key: TextureKey, entry: CachedEntry<T>, mut on_evict: impl FnMut(T)) {
        let (cache, total_bytes, max_count, max_bytes) = match key.kind {
            TextureKind::Full => (
                &mut self.full,
                &mut self.full_bytes,
                self.config.full_max_count,
                self.config.full_max_bytes,
            ),
            TextureKind::Thumb => (
                &mut self.thumb,
                &mut self.thumb_bytes,
                self.config.thumb_max_count,
                self.config.thumb_max_bytes,
            ),
        };

        if max_count == 0 {
            on_evict(entry.texture);
            return;
        }

        if let Some(old) = cache.pop(&key.id) {
            *total_bytes = total_bytes.saturating_sub(old.bytes);
            on_evict(old.texture);
        }

        *total_bytes += entry.bytes;
        if let Some((_, evicted)) = cache.push(key.id, entry) {
            *total_bytes = total_bytes.saturating_sub(evicted.bytes);
            on_evict(evicted.texture);
        }

        while cache.len() > max_count || (*total_bytes > max_bytes && cache.len() > 1) {
            if let Some((_, evicted)) = cache.pop_lru() {
                *total_bytes = total_bytes.saturating_sub(evicted.bytes);
                on_evict(evicted.texture);
            } else {
                break;
            }
        }
    }

    pub fn invalidate_photo(&mut self, id: &PhotoId, mut on_evict: impl FnMut(T)) {
        if let Some(old) = self.full.pop(id) {
            self.full_bytes = self.full_bytes.saturating_sub(old.bytes);
            on_evict(old.texture);
        }
        if let Some(old) = self.thumb.pop(id) {
            self.thumb_bytes = self.thumb_bytes.saturating_sub(old.bytes);
            on_evict(old.texture);
        }
    }

    pub fn clear(&mut self, mut on_evict: impl FnMut(T)) {
        while let Some((_, old)) = self.full.pop_lru() {
            on_evict(old.texture);
        }
        self.full_bytes = 0;
        while let Some((_, old)) = self.thumb.pop_lru() {
            on_evict(old.texture);
        }
        self.thumb_bytes = 0;
    }

    pub fn full_len(&self) -> usize {
        self.full.len()
    }

    pub fn thumb_len(&self) -> usize {
        self.thumb.len()
    }

    pub fn full_bytes(&self) -> usize {
        self.full_bytes
    }

    pub fn thumb_bytes(&self) -> usize {
        self.thumb_bytes
    }
}

#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// Decodes a JPEG file from disk into tightly-packed RGB8 pixels.
pub fn decode_jpeg_rgb(path: &Path) -> Result<DecodedImage, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(&bytes, options);
    let rgb = decoder
        .decode()
        .map_err(|e| format!("decode {}: {e:?}", path.display()))?;
    let info = decoder
        .info()
        .ok_or_else(|| format!("missing JPEG info for {}", path.display()))?;
    let width = u32::from(info.width);
    let height = u32::from(info.height);
    if width == 0 || height == 0 {
        return Err(format!("zero dimensions in {}", path.display()));
    }
    let expected = (width as usize) * (height as usize) * 3;
    if rgb.len() < expected {
        return Err(format!(
            "short RGB buffer for {}: got {}, expected {expected}",
            path.display(),
            rgb.len()
        ));
    }
    Ok(DecodedImage { width, height, rgb })
}

struct DecodeJob {
    key: TextureKey,
    path: PathBuf,
    generation: u64,
}

struct DecodeResult {
    key: TextureKey,
    generation: u64,
    image: Result<DecodedImage, String>,
}

#[derive(Default)]
struct DecodeQueue {
    jobs: VecDeque<DecodeJob>,
    closed: bool,
}

pub struct TextureCache {
    pool: LruTexturePool<glow::Texture>,
    uploads_per_frame: usize,
    generation: u64,
    in_flight: HashMap<TextureKey, u64>,
    failed: HashSet<TextureKey>,
    pending_results: VecDeque<DecodeResult>,
    queue: Arc<(Mutex<DecodeQueue>, Condvar)>,
    result_rx: mpsc::Receiver<DecodeResult>,
    workers: Vec<JoinHandle<()>>,
}

impl TextureCache {
    pub fn new(config: TextureBudgetConfig) -> Self {
        let queue = Arc::new((Mutex::new(DecodeQueue::default()), Condvar::new()));
        let (result_tx, result_rx) = mpsc::channel::<DecodeResult>();

        let mut workers = Vec::with_capacity(DECODE_WORKERS);
        for idx in 0..DECODE_WORKERS {
            let q = Arc::clone(&queue);
            let tx = result_tx.clone();
            let handle = thread::Builder::new()
                .name(format!("moldura-tex-decode-{idx}"))
                .spawn(move || loop {
                    let job = {
                        let (lock, cvar) = &*q;
                        let mut guard = lock.lock().expect("decode queue poisoned");
                        while guard.jobs.is_empty() && !guard.closed {
                            guard = cvar.wait(guard).expect("decode queue poisoned");
                        }
                        if guard.closed {
                            return;
                        }
                        // LIFO: decode the most recently requested (currently visible) tile first.
                        guard.jobs.pop_back()
                    };
                    if let Some(job) = job {
                        let image = decode_jpeg_rgb(&job.path);
                        if tx
                            .send(DecodeResult {
                                key: job.key,
                                generation: job.generation,
                                image,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                })
                .expect("failed to spawn texture decode worker");
            workers.push(handle);
        }

        Self {
            pool: LruTexturePool::new(config),
            uploads_per_frame: config.uploads_per_frame.max(1),
            generation: 1,
            in_flight: HashMap::new(),
            failed: HashSet::new(),
            pending_results: VecDeque::new(),
            queue,
            result_rx,
            workers,
        }
    }

    /// Schedules a background decode if not already cached or in flight.
    pub fn prefetch(&mut self, id: &PhotoId, kind: TextureKind, path: PathBuf) {
        let _ = self.request(id, kind, path);
    }

    /// Looks up a texture in the cache, scheduling a background decode if not yet requested.
    pub fn request(&mut self, id: &PhotoId, kind: TextureKind, path: PathBuf) -> TextureLookup {
        let key = TextureKey {
            id: id.clone(),
            kind,
        };
        if let Some(entry) = self.pool.get(&key) {
            return TextureLookup::Ready {
                texture: entry.texture,
                width: entry.width,
                height: entry.height,
            };
        }
        if self.failed.contains(&key) {
            return TextureLookup::Failed;
        }
        if self.in_flight.contains_key(&key) {
            return TextureLookup::Loading;
        }

        let gen = self.generation;
        self.in_flight.insert(key.clone(), gen);

        let (lock, cvar) = &*self.queue;
        let mut guard = lock.lock().expect("decode queue poisoned");
        while guard.jobs.len() >= MAX_PENDING_JOBS {
            if let Some(dropped) = guard.jobs.pop_front() {
                self.in_flight.remove(&dropped.key);
            }
        }
        guard.jobs.push_back(DecodeJob {
            key,
            path,
            generation: gen,
        });
        cvar.notify_one();
        TextureLookup::Loading
    }

    /// Drains decoded images from the worker and uploads up to `uploads_per_frame` GL textures.
    ///
    /// # Safety
    /// Requires a current GL/GLES context.
    pub unsafe fn pump_uploads(&mut self, gl: &glow::Context) {
        while let Ok(res) = self.result_rx.try_recv() {
            self.pending_results.push_back(res);
        }

        let mut uploaded = 0;
        while uploaded < self.uploads_per_frame {
            let Some(res) = self.pending_results.pop_front() else {
                break;
            };

            let is_current = self
                .in_flight
                .get(&res.key)
                .is_some_and(|&expected| expected == res.generation);
            if !is_current {
                continue;
            }
            self.in_flight.remove(&res.key);

            match res.image {
                Ok(img) => match upload_rgb_texture(gl, img.width, img.height, &img.rgb) {
                    Ok(texture) => {
                        let bytes = (img.width as usize) * (img.height as usize) * 3;
                        self.pool.insert(
                            res.key,
                            CachedEntry {
                                texture,
                                width: img.width,
                                height: img.height,
                                bytes,
                            },
                            |evicted| gl.delete_texture(evicted),
                        );
                        uploaded += 1;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to upload GL texture");
                        self.failed.insert(res.key);
                    }
                },
                Err(err) => {
                    tracing::debug!(error = %err, "background JPEG decode failed");
                    self.failed.insert(res.key);
                }
            }
        }
    }

    /// # Safety
    /// Requires a current GL/GLES context.
    pub unsafe fn invalidate_photo(&mut self, gl: &glow::Context, id: &PhotoId) {
        for kind in [TextureKind::Full, TextureKind::Thumb] {
            let key = TextureKey {
                id: id.clone(),
                kind,
            };
            self.in_flight.remove(&key);
            self.failed.remove(&key);
        }
        self.pool.invalidate_photo(id, |tex| gl.delete_texture(tex));
    }

    /// # Safety
    /// Requires a current GL/GLES context.
    pub unsafe fn clear(&mut self, gl: &glow::Context) {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight.clear();
        self.failed.clear();
        self.pending_results.clear();
        self.pool.clear(|tex| gl.delete_texture(tex));
    }

    pub fn has_pending_uploads(&self) -> bool {
        !self.in_flight.is_empty() || !self.pending_results.is_empty()
    }
}

impl Drop for TextureCache {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.queue;
            let mut guard = lock.lock().expect("decode queue poisoned");
            guard.closed = true;
            guard.jobs.clear();
            cvar.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

unsafe fn upload_rgb_texture(
    gl: &glow::Context,
    width: u32,
    height: u32,
    rgb: &[u8],
) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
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
        glow::RGB as i32,
        width as i32,
        height as i32,
        0,
        glow::RGB,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(rgb)),
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(seed: &str) -> PhotoId {
        PhotoId::from_content(seed.as_bytes())
    }

    #[test]
    fn lru_evicts_oldest_by_count_and_respects_recency() {
        let cfg = TextureBudgetConfig {
            full_max_count: 2,
            full_max_bytes: 1024 * 1024,
            thumb_max_count: 2,
            thumb_max_bytes: 1024 * 1024,
            uploads_per_frame: 2,
        };
        let mut pool = LruTexturePool::<u32>::new(cfg);
        let mut evicted = Vec::new();

        let a = id("a");
        let b = id("b");
        let c = id("c");

        pool.insert(
            TextureKey {
                id: a.clone(),
                kind: TextureKind::Full,
            },
            CachedEntry {
                texture: 1,
                width: 10,
                height: 10,
                bytes: 300,
            },
            |t| evicted.push(t),
        );
        pool.insert(
            TextureKey {
                id: b.clone(),
                kind: TextureKind::Full,
            },
            CachedEntry {
                texture: 2,
                width: 10,
                height: 10,
                bytes: 300,
            },
            |t| evicted.push(t),
        );
        // Touch `a` so `b` becomes the least-recently-used.
        assert!(pool
            .get(&TextureKey {
                id: a.clone(),
                kind: TextureKind::Full
            })
            .is_some());

        pool.insert(
            TextureKey {
                id: c.clone(),
                kind: TextureKind::Full,
            },
            CachedEntry {
                texture: 3,
                width: 10,
                height: 10,
                bytes: 300,
            },
            |t| evicted.push(t),
        );

        assert_eq!(evicted, vec![2]);
        assert_eq!(pool.full_len(), 2);
        assert!(pool
            .get(&TextureKey {
                id: a,
                kind: TextureKind::Full
            })
            .is_some());
        assert!(pool
            .get(&TextureKey {
                id: c,
                kind: TextureKind::Full
            })
            .is_some());
    }

    #[test]
    fn lru_evicts_by_byte_budget_and_clears_cleanly() {
        let cfg = TextureBudgetConfig {
            full_max_count: 10,
            full_max_bytes: 500,
            thumb_max_count: 10,
            thumb_max_bytes: 500,
            uploads_per_frame: 2,
        };
        let mut pool = LruTexturePool::<u32>::new(cfg);
        let mut evicted = Vec::new();

        for i in 0..3u32 {
            pool.insert(
                TextureKey {
                    id: id(&format!("p{i}")),
                    kind: TextureKind::Thumb,
                },
                CachedEntry {
                    texture: i + 10,
                    width: 10,
                    height: 10,
                    bytes: 250,
                },
                |t| evicted.push(t),
            );
        }

        // Budget 500 allows at most 2 * 250 = 500 bytes, so texture 10 was evicted.
        assert_eq!(evicted, vec![10]);
        assert_eq!(pool.thumb_len(), 2);
        assert_eq!(pool.thumb_bytes(), 500);

        pool.clear(|t| evicted.push(t));
        assert_eq!(pool.thumb_len(), 0);
        assert_eq!(pool.thumb_bytes(), 0);
        assert_eq!(evicted.len(), 3);
    }

    #[test]
    fn decode_jpeg_rgb_handles_missing_and_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist.jpg");
        assert!(decode_jpeg_rgb(&missing).is_err());

        let corrupt = dir.path().join("corrupt.jpg");
        std::fs::write(&corrupt, b"not a jpeg").unwrap();
        assert!(decode_jpeg_rgb(&corrupt).is_err());
    }

    #[test]
    fn decode_jpeg_rgb_decodes_valid_16x16_jpeg() {
        // Valid 16x16 yuvj420p baseline JPEG generated by ffmpeg (505 bytes).
        const TINY_JPEG: &[u8] = &[
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x02, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xfe, 0x00, 0x10, 0x4c, 0x61, 0x76, 0x63,
            0x36, 0x30, 0x2e, 0x33, 0x31, 0x2e, 0x31, 0x30, 0x32, 0x00, 0xff, 0xdb, 0x00, 0x43,
            0x00, 0x08, 0x04, 0x04, 0x04, 0x04, 0x04, 0x05, 0x05, 0x05, 0x05, 0x05, 0x05, 0x06,
            0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x07, 0x07,
            0x07, 0x08, 0x08, 0x08, 0x07, 0x07, 0x07, 0x06, 0x06, 0x07, 0x07, 0x08, 0x08, 0x08,
            0x08, 0x09, 0x09, 0x09, 0x08, 0x08, 0x08, 0x08, 0x09, 0x09, 0x0a, 0x0a, 0x0a, 0x0c,
            0x0c, 0x0b, 0x0b, 0x0e, 0x0e, 0x0e, 0x11, 0x11, 0x14, 0xff, 0xc4, 0x00, 0x6c, 0x00,
            0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x06, 0x03, 0x05, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x10, 0x00, 0x02, 0x02,
            0x01, 0x04, 0x00, 0x05, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
            0x04, 0x02, 0x05, 0x01, 0x11, 0x07, 0x12, 0x06, 0x22, 0x21, 0x14, 0x00, 0x13, 0x16,
            0x24, 0x23, 0x31, 0x41, 0x15, 0x11, 0x00, 0x02, 0x01, 0x04, 0x03, 0x01, 0x01, 0x01,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x06, 0x05, 0x11,
            0x04, 0x13, 0x12, 0x14, 0x21, 0x22, 0x15, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x10,
            0x00, 0x10, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00, 0xff, 0xda,
            0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0x33, 0x2a,
            0x8b, 0x5d, 0xbd, 0xda, 0xba, 0x26, 0x93, 0xb0, 0x3a, 0x76, 0x36, 0x49, 0x2f, 0x69,
            0x36, 0xab, 0xda, 0x38, 0x67, 0x00, 0xbd, 0x25, 0xda, 0x50, 0x50, 0x24, 0x22, 0x02,
            0x42, 0x50, 0x55, 0xce, 0x2c, 0x46, 0x3a, 0xe3, 0x25, 0x91, 0x31, 0xce, 0x70, 0xc4,
            0x73, 0xed, 0xb7, 0x79, 0xee, 0x2b, 0xec, 0xd7, 0x6c, 0x46, 0xc6, 0xaa, 0xbd, 0x35,
            0x2a, 0xc2, 0xd2, 0xff, 0x00, 0xe8, 0x20, 0x92, 0x2b, 0x42, 0x24, 0x4c, 0x9e, 0x94,
            0x6c, 0x7a, 0x71, 0x0e, 0x4b, 0x46, 0x2c, 0x44, 0x4c, 0x9c, 0x8b, 0xfe, 0x51, 0x8f,
            0x27, 0xcc, 0x72, 0x5e, 0x51, 0xd7, 0x19, 0xca, 0xb7, 0x57, 0xaf, 0x77, 0x0d, 0xb4,
            0xeb, 0x62, 0xfa, 0x96, 0xad, 0x18, 0x23, 0x57, 0x57, 0x54, 0x62, 0xfc, 0xcb, 0x1e,
            0x30, 0xca, 0x4b, 0x26, 0xb4, 0x4a, 0x4f, 0xbb, 0x16, 0x07, 0xf3, 0x49, 0x49, 0x68,
            0x39, 0x67, 0xc3, 0x99, 0x66, 0x3c, 0xa5, 0xc7, 0xce, 0x3b, 0xb7, 0x57, 0xd8, 0xf7,
            0x1a, 0xfe, 0xc6, 0xa0, 0x14, 0x36, 0xca, 0xe4, 0x5c, 0x38, 0x14, 0x4a, 0x34, 0xee,
            0x4d, 0xa6, 0x01, 0x2f, 0x08, 0xe2, 0x00, 0xfe, 0xe2, 0x0e, 0x5e, 0x52, 0x97, 0x94,
            0xb5, 0xfe, 0x7b, 0x9b, 0x80, 0x8e, 0xa6, 0x4a, 0x46, 0x4a, 0x4f, 0x08, 0x2d, 0xad,
            0x50, 0x9a, 0x93, 0x07, 0xf9, 0x4d, 0x3b, 0x11, 0x6e, 0xe9, 0xc8, 0xbb, 0x7e, 0x66,
            0xb8, 0x98, 0xd4, 0x6c, 0xfc, 0x84, 0x4f, 0xc4, 0x18, 0xe7, 0xa8, 0x71, 0x93, 0x51,
            0x97, 0x62, 0xa4, 0xb3, 0x53, 0xf7, 0x7e, 0x8d, 0x73, 0x84, 0xde, 0x46, 0xdc, 0x7b,
            0x61, 0x44, 0x0e, 0x78, 0xea, 0x35, 0xb1, 0x67, 0x6e, 0x4c, 0x6a, 0x4e, 0xd1, 0xc6,
            0xf6, 0x4f, 0x16, 0x25, 0x73, 0x18, 0x8a, 0x02, 0xb8, 0xe0, 0xfc, 0xff, 0x00, 0xff,
            0xd9,
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.jpg");
        std::fs::write(&path, TINY_JPEG).unwrap();
        let decoded = decode_jpeg_rgb(&path).unwrap();
        assert_eq!(decoded.width, 16);
        assert_eq!(decoded.height, 16);
        assert_eq!(decoded.rgb.len(), 16 * 16 * 3);
    }
}
