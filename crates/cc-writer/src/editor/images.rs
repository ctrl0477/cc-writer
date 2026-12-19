//! Decoded image previews for rendered `![alt](path)` cards.
//!
//! Paths resolve against the note's folder, then the vault root (see
//! [`ccw_core::vault::resolve_local_image`]). Decoded pixels are cached per absolute path and
//! invalidated when the file's modified time or size changes. Remote URLs are never fetched;
//! missing or undecodable files become explicit card states instead of errors.
//!
//! Decoding never runs on the render path: [`ImagePreviewStore::status`] queues a
//! [`ImageDecodeRequest`] and reports [`ImageStatus::Loading`]; the editor decodes queued files
//! on a background thread with [`decode_file`] and hands the result back through
//! [`ImagePreviewStore::finish_decode`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ccw_core::vault::{is_remote_image_url, resolve_local_image};
use gpui::RenderImage;
use image::metadata::Orientation;
use image::{DynamicImage, Frame, ImageDecoder, ImageReader};

/// Longest edge kept in memory for a preview; larger photos are downscaled once at decode time.
const MAX_DECODE_EDGE_PX: u32 = 2048;
/// Maximum number of decoded previews retained in memory at once before LRU eviction.
const MAX_CACHED_IMAGES: usize = 64;

/// Base directories used to resolve relative image paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageRoots {
    /// Folder containing the active note.
    pub note_dir: Option<PathBuf>,
    /// Root of the vault containing the active note.
    pub vault_root: Option<PathBuf>,
}

/// A decoded, GPU-ready preview plus its original pixel dimensions.
#[derive(Clone)]
pub struct DecodedImage {
    pub image: Arc<RenderImage>,
    /// Original width in pixels (before any decode-time downscale).
    pub width: u32,
    /// Original height in pixels (before any decode-time downscale).
    pub height: u32,
}

/// File modified time and size, used to notice edits on disk.
pub type FileStamp = (Option<SystemTime>, u64);

/// A file that must be decoded off the render path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageDecodeRequest {
    pub path: PathBuf,
    pub stamp: FileStamp,
}

/// Outcome of resolving one image reference for display.
#[derive(Clone)]
pub enum ImageStatus {
    /// File found and decoded.
    Ready {
        decoded: DecodedImage,
        path: PathBuf,
    },
    /// File found; its pixels are being decoded in the background. `size` holds the original
    /// pixel size when an earlier decode of the same file revision is known, so the card can
    /// reserve its final height.
    Loading {
        path: PathBuf,
        size: Option<(u32, u32)>,
    },
    /// No candidate file exists on disk.
    Missing,
    /// Remote URL or data URI; intentionally not fetched.
    Remote,
    /// File exists but cannot be decoded (corrupt, unsupported format such as SVG).
    Unreadable { path: PathBuf },
}

struct CachedFile {
    stamp: FileStamp,
    decoded: Option<DecodedImage>,
    last_used: u64,
}

impl CachedFile {
    /// `true` when nothing outside the cache (such as a shaped image card) still holds the
    /// decoded pixels, so dropping the entry really frees them and their GPU tile.
    fn is_unreferenced(&self) -> bool {
        self.decoded
            .as_ref()
            .is_none_or(|d| Arc::strong_count(&d.image) == 1)
    }
}

/// Per-editor bounded LRU cache of decoded image previews.
///
/// Only entries that no image card still references are evicted, so the canvas never releases
/// the GPU tile of a picture it is about to paint. Callers keep memory bounded by releasing the
/// previews of off-screen cards when [`Self::over_capacity`] reports `true`.
#[derive(Default)]
pub struct ImagePreviewStore {
    roots: ImageRoots,
    files: HashMap<PathBuf, CachedFile>,
    use_clock: u64,
    /// Images replaced or evicted from the cache; the canvas releases their GPU tiles.
    retired: Vec<Arc<RenderImage>>,
    /// Decodes in flight, keyed by path, with the file revision being decoded.
    pending: HashMap<PathBuf, FileStamp>,
    /// Decodes queued since the last [`Self::take_decode_requests`].
    requests: Vec<ImageDecodeRequest>,
    /// Original pixel size of every decoded file revision, kept after eviction (a few bytes
    /// each) so a card being decoded again reserves the right height.
    known_sizes: HashMap<PathBuf, (FileStamp, u32, u32)>,
}

impl ImagePreviewStore {
    /// Update base directories. Returns `true` when they changed (callers must reshape image cards).
    pub fn set_roots(&mut self, roots: ImageRoots) -> bool {
        if self.roots == roots {
            return false;
        }
        self.roots = roots;
        true
    }

    /// Clear all cached previews (e.g. when switching documents) and retire their GPU textures.
    /// Decodes still in flight are forgotten, so their results are discarded when they arrive.
    pub fn clear(&mut self) {
        for (_, cached) in self.files.drain() {
            if let Some(decoded) = cached.decoded {
                self.retired.push(decoded.image);
            }
        }
        self.pending.clear();
        self.requests.clear();
        self.known_sizes.clear();
    }

    /// Resolve and load one Markdown image destination.
    pub fn status(&mut self, url: &str) -> ImageStatus {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return ImageStatus::Missing;
        }
        if is_remote_image_url(trimmed) {
            return ImageStatus::Remote;
        }
        let Some(path) = resolve_local_image(
            trimmed,
            self.roots.note_dir.as_deref(),
            self.roots.vault_root.as_deref(),
        ) else {
            return ImageStatus::Missing;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return ImageStatus::Missing;
        };
        let stamp = (meta.modified().ok(), meta.len());

        self.use_clock = self.use_clock.wrapping_add(1);
        let tick = self.use_clock;

        if let Some(cached) = self.files.get_mut(&path) {
            cached.last_used = tick;
            if cached.stamp == stamp {
                return match cached.decoded.clone() {
                    Some(decoded) => ImageStatus::Ready { decoded, path },
                    None => ImageStatus::Unreadable { path },
                };
            }
        }

        // Not decoded yet, or edited on disk since: decode off the render path.
        if self.pending.get(&path) != Some(&stamp) {
            self.pending.insert(path.clone(), stamp);
            self.requests.push(ImageDecodeRequest {
                path: path.clone(),
                stamp,
            });
        }
        // Keep showing the previous picture of an edited file until the new one is ready.
        if let Some(decoded) = self.files.get(&path).and_then(|c| c.decoded.clone()) {
            return ImageStatus::Ready { decoded, path };
        }
        let size = self
            .known_sizes
            .get(&path)
            .filter(|(known_stamp, _, _)| *known_stamp == stamp)
            .map(|&(_, w, h)| (w, h));
        ImageStatus::Loading { path, size }
    }

    /// Drain the decodes queued since the last call. Run each with [`decode_file`] off the
    /// render path and report it back with [`Self::finish_decode`].
    pub fn take_decode_requests(&mut self) -> Vec<ImageDecodeRequest> {
        std::mem::take(&mut self.requests)
    }

    /// Store the result of a background decode. Returns `true` when it was accepted, in which
    /// case image cards must be reshaped to show it. Results for a revision that is no longer
    /// awaited (the file changed again, or the cache was cleared) are dropped.
    pub fn finish_decode(
        &mut self,
        request: ImageDecodeRequest,
        decoded: Option<DecodedImage>,
    ) -> bool {
        let ImageDecodeRequest { path, stamp } = request;
        if self.pending.get(&path) != Some(&stamp) {
            return false;
        }
        self.pending.remove(&path);
        if let Some(d) = &decoded {
            self.known_sizes
                .insert(path.clone(), (stamp, d.width, d.height));
        }
        self.use_clock = self.use_clock.wrapping_add(1);
        if let Some(old) = self.files.insert(
            path,
            CachedFile {
                stamp,
                decoded,
                last_used: self.use_clock,
            },
        ) && let Some(old_decoded) = old.decoded
        {
            self.retired.push(old_decoded.image);
        }
        // No eviction here: the card waiting for this picture has not been reshaped yet, so the
        // new entry is still unreferenced. The canvas evicts once per frame, after shaping.
        true
    }

    /// `true` while more previews are held than the cache allows, because image cards still
    /// reference them. Callers should release the previews of off-screen cards and then call
    /// [`Self::evict_unreferenced`].
    pub fn over_capacity(&self) -> bool {
        self.files.len() > MAX_CACHED_IMAGES
    }

    /// Evict least recently used entries that no image card references until the cache is
    /// back under its limit (or nothing more can be evicted).
    pub fn evict_unreferenced(&mut self) {
        while self.files.len() > MAX_CACHED_IMAGES {
            let victim = self
                .files
                .iter()
                .filter(|(_, entry)| entry.is_unreferenced())
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(p, _)| p.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some(old) = self.files.remove(&victim)
                && let Some(decoded) = old.decoded
            {
                self.retired.push(decoded.image);
            }
        }
    }

    /// Drain images that left the cache since the last call.
    pub fn take_retired(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired)
    }
}

/// Decode a file into BGRA pixels (gpui's native layout), honoring EXIF orientation.
/// Returns `None` when the format is unsupported or corrupt. Slow for large photos: call it
/// from a background thread, never while rendering.
pub fn decode_file(path: &Path) -> Option<DecodedImage> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return None;
    }
    let bounded = if width > MAX_DECODE_EDGE_PX || height > MAX_DECODE_EDGE_PX {
        decoded.thumbnail(MAX_DECODE_EDGE_PX, MAX_DECODE_EDGE_PX)
    } else {
        decoded
    };
    let mut rgba = bounded.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let image = Arc::new(RenderImage::new(vec![Frame::new(rgba)]));
    Some(DecodedImage {
        image,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Unique scratch directory removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let id = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("ccw_preview_{tag}_{}_{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Resolve `url` the way the editor does across frames: ask, decode queued files, ask again.
    fn load(store: &mut ImagePreviewStore, url: &str) -> ImageStatus {
        let first = store.status(url);
        let requests = store.take_decode_requests();
        if requests.is_empty() {
            return first;
        }
        for request in requests {
            let decoded = decode_file(&request.path);
            store.finish_decode(request, decoded);
        }
        store.status(url)
    }

    fn store_for(note_dir: &Path) -> ImagePreviewStore {
        let mut store = ImagePreviewStore::default();
        store.set_roots(ImageRoots {
            note_dir: Some(note_dir.to_path_buf()),
            vault_root: None,
        });
        store
    }

    #[test]
    fn png_decodes_to_bgra_with_original_dimensions() {
        let dir = Scratch::new("png");
        let mut pixels = RgbaImage::from_pixel(40, 20, Rgba([255, 0, 0, 255]));
        pixels.put_pixel(0, 0, Rgba([1, 2, 3, 4]));
        pixels.save(dir.0.join("red.png")).unwrap();

        let mut store = store_for(&dir.0);
        match load(&mut store, "red.png") {
            ImageStatus::Ready { decoded, .. } => {
                assert_eq!((decoded.width, decoded.height), (40, 20));
                let bytes = decoded.image.as_bytes(0).expect("frame 0");
                // Red RGBA (255,0,0,255) is stored as BGRA (0,0,255,255).
                assert_eq!(&bytes[0..4], &[3, 2, 1, 4]);
                assert_eq!(&bytes[4..8], &[0, 0, 255, 255]);
            }
            _ => panic!("expected ready preview"),
        }
    }

    #[test]
    fn missing_remote_and_unreadable_images_degrade_without_errors() {
        let dir = Scratch::new("states");
        std::fs::write(dir.0.join("notes.png"), b"not really a png").unwrap();
        let mut store = store_for(&dir.0);

        assert!(matches!(
            load(&mut store, "absent.png"),
            ImageStatus::Missing
        ));
        assert!(matches!(load(&mut store, ""), ImageStatus::Missing));
        assert!(matches!(
            load(&mut store, "https://example.com/a.png"),
            ImageStatus::Remote
        ));
        assert!(matches!(
            load(&mut store, "data:image/png;base64,AAAA"),
            ImageStatus::Remote
        ));
        assert!(matches!(
            load(&mut store, "notes.png"),
            ImageStatus::Unreadable { .. }
        ));
    }

    #[test]
    fn edited_files_are_redecoded_and_old_pixels_are_retired() {
        let dir = Scratch::new("retire");
        RgbaImage::from_pixel(8, 8, Rgba([0, 255, 0, 255]))
            .save(dir.0.join("pic.png"))
            .unwrap();
        let mut store = store_for(&dir.0);
        assert!(matches!(
            load(&mut store, "pic.png"),
            ImageStatus::Ready { .. }
        ));
        assert!(store.take_retired().is_empty());

        // A different size changes the stamp, so the file is decoded again.
        RgbaImage::from_pixel(16, 4, Rgba([0, 0, 255, 255]))
            .save(dir.0.join("pic.png"))
            .unwrap();
        match load(&mut store, "pic.png") {
            ImageStatus::Ready { decoded, .. } => {
                assert_eq!((decoded.width, decoded.height), (16, 4));
            }
            _ => panic!("expected refreshed preview"),
        }
        assert_eq!(store.take_retired().len(), 1);
        assert!(store.take_retired().is_empty());
    }

    #[test]
    fn oversized_images_are_downscaled_for_memory_but_keep_natural_size() {
        let dir = Scratch::new("big");
        RgbaImage::from_pixel(MAX_DECODE_EDGE_PX + 100, 10, Rgba([9, 9, 9, 255]))
            .save(dir.0.join("wide.png"))
            .unwrap();
        let mut store = store_for(&dir.0);
        match load(&mut store, "wide.png") {
            ImageStatus::Ready { decoded, .. } => {
                assert_eq!(decoded.width, MAX_DECODE_EDGE_PX + 100);
                let bytes = decoded.image.as_bytes(0).unwrap();
                assert!(bytes.len() <= (MAX_DECODE_EDGE_PX as usize) * 4 * 10 * 2);
            }
            _ => panic!("expected ready preview"),
        }
    }

    #[test]
    fn decoding_is_deferred_and_reported_once() {
        let dir = Scratch::new("deferred");
        RgbaImage::from_pixel(6, 3, Rgba([1, 2, 3, 255]))
            .save(dir.0.join("pic.png"))
            .unwrap();
        let mut store = store_for(&dir.0);

        // The render path never decodes: it queues one request and reports Loading.
        assert!(matches!(
            store.status("pic.png"),
            ImageStatus::Loading { size: None, .. }
        ));
        assert!(matches!(
            store.status("pic.png"),
            ImageStatus::Loading { .. }
        ));
        let requests = store.take_decode_requests();
        assert_eq!(requests.len(), 1);

        let decoded = decode_file(&requests[0].path);
        assert!(store.finish_decode(requests[0].clone(), decoded.clone()));
        assert!(matches!(store.status("pic.png"), ImageStatus::Ready { .. }));
        assert!(store.take_decode_requests().is_empty());

        // A result for a revision nobody waits for any more is dropped.
        assert!(!store.finish_decode(requests[0].clone(), decoded));
    }

    #[test]
    fn results_arriving_after_clear_are_discarded() {
        let dir = Scratch::new("cleared");
        RgbaImage::from_pixel(2, 2, Rgba([1, 2, 3, 255]))
            .save(dir.0.join("pic.png"))
            .unwrap();
        let mut store = store_for(&dir.0);
        let _ = store.status("pic.png");
        let request = store.take_decode_requests().remove(0);
        store.clear();
        let decoded = decode_file(&request.path);
        assert!(!store.finish_decode(request, decoded));
        assert!(store.take_retired().is_empty());
    }

    #[test]
    fn eviction_skips_previews_still_held_by_cards() {
        let dir = Scratch::new("evict");
        let mut store = store_for(&dir.0);
        let mut held = Vec::new();
        for i in 0..(MAX_CACHED_IMAGES + 4) {
            let name = format!("p{i}.png");
            RgbaImage::from_pixel(2, 2, Rgba([i as u8, 0, 0, 255]))
                .save(dir.0.join(&name))
                .unwrap();
            if let ImageStatus::Ready { decoded, .. } = load(&mut store, &name) {
                // Every card still shows its picture: nothing may be retired.
                held.push(decoded);
            }
        }
        assert_eq!(held.len(), MAX_CACHED_IMAGES + 4);
        assert!(store.take_retired().is_empty());
        assert!(store.over_capacity());

        // Once cards let go of their previews, the oldest ones are evicted down to the limit.
        held.clear();
        store.evict_unreferenced();
        assert!(!store.over_capacity());
        assert_eq!(store.take_retired().len(), 4);

        // An evicted file reloads at its known size while it is decoded again.
        assert!(matches!(
            store.status("p0.png"),
            ImageStatus::Loading {
                size: Some((2, 2)),
                ..
            }
        ));
    }

    #[test]
    fn changing_roots_reports_once() {
        let mut store = ImagePreviewStore::default();
        let roots = ImageRoots {
            note_dir: Some(PathBuf::from("/a")),
            vault_root: None,
        };
        assert!(store.set_roots(roots.clone()));
        assert!(!store.set_roots(roots));
    }

    #[test]
    fn clear_retires_all_cached_images() {
        let dir = Scratch::new("clear");
        RgbaImage::from_pixel(4, 4, Rgba([10, 20, 30, 255]))
            .save(dir.0.join("a.png"))
            .unwrap();
        RgbaImage::from_pixel(4, 4, Rgba([40, 50, 60, 255]))
            .save(dir.0.join("b.png"))
            .unwrap();
        let mut store = store_for(&dir.0);
        assert!(matches!(
            load(&mut store, "a.png"),
            ImageStatus::Ready { .. }
        ));
        assert!(matches!(
            load(&mut store, "b.png"),
            ImageStatus::Ready { .. }
        ));
        store.clear();
        assert_eq!(store.take_retired().len(), 2);
        assert!(store.take_retired().is_empty());
    }
}
