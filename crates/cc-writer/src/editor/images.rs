//! Decoded image previews for rendered `![alt](path)` cards.
//!
//! Paths resolve against the note's folder, then the vault root (see
//! [`ccw_core::vault::resolve_local_image`]). Decoded pixels are cached per absolute path and
//! invalidated when the file's modified time or size changes. Remote URLs are never fetched;
//! missing or undecodable files become explicit card states instead of errors.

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

/// Outcome of resolving one image reference for display.
#[derive(Clone)]
pub enum ImageStatus {
    /// File found and decoded.
    Ready {
        decoded: DecodedImage,
        path: PathBuf,
    },
    /// No candidate file exists on disk.
    Missing,
    /// Remote URL or data URI; intentionally not fetched.
    Remote,
    /// File exists but cannot be decoded (corrupt, unsupported format such as SVG).
    Unreadable { path: PathBuf },
}

struct CachedFile {
    stamp: (Option<SystemTime>, u64),
    decoded: Option<DecodedImage>,
    last_used: u64,
}

/// Per-editor bounded LRU cache of decoded image previews.
#[derive(Default)]
pub struct ImagePreviewStore {
    roots: ImageRoots,
    files: HashMap<PathBuf, CachedFile>,
    use_clock: u64,
    /// Images replaced or evicted from the cache; the canvas releases their GPU tiles.
    retired: Vec<Arc<RenderImage>>,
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
    pub fn clear(&mut self) {
        for (_, cached) in self.files.drain() {
            if let Some(decoded) = cached.decoded {
                self.retired.push(decoded.image);
            }
        }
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

        let fresh = if let Some(cached) = self.files.get_mut(&path)
            && cached.stamp == stamp
        {
            cached.last_used = tick;
            true
        } else {
            false
        };

        if !fresh {
            let decoded = decode_file(&path);
            if let Some(old) = self.files.insert(
                path.clone(),
                CachedFile {
                    stamp,
                    decoded,
                    last_used: tick,
                },
            ) && let Some(old_decoded) = old.decoded
            {
                self.retired.push(old_decoded.image);
            }
            self.evict_if_over_capacity(&path);
        }

        match self.files.get(&path).and_then(|c| c.decoded.clone()) {
            Some(decoded) => ImageStatus::Ready { decoded, path },
            None => ImageStatus::Unreadable { path },
        }
    }

    fn evict_if_over_capacity(&mut self, keep: &Path) {
        while self.files.len() > MAX_CACHED_IMAGES {
            let victim = self
                .files
                .iter()
                .filter(|(p, _)| p.as_path() != keep)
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
/// Returns `None` when the format is unsupported or corrupt.
fn decode_file(path: &Path) -> Option<DecodedImage> {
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
        match store.status("red.png") {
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

        assert!(matches!(store.status("absent.png"), ImageStatus::Missing));
        assert!(matches!(store.status(""), ImageStatus::Missing));
        assert!(matches!(
            store.status("https://example.com/a.png"),
            ImageStatus::Remote
        ));
        assert!(matches!(
            store.status("data:image/png;base64,AAAA"),
            ImageStatus::Remote
        ));
        assert!(matches!(
            store.status("notes.png"),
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
        assert!(matches!(store.status("pic.png"), ImageStatus::Ready { .. }));
        assert!(store.take_retired().is_empty());

        // A different size changes the stamp, so the file is decoded again.
        RgbaImage::from_pixel(16, 4, Rgba([0, 0, 255, 255]))
            .save(dir.0.join("pic.png"))
            .unwrap();
        match store.status("pic.png") {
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
        match store.status("wide.png") {
            ImageStatus::Ready { decoded, .. } => {
                assert_eq!(decoded.width, MAX_DECODE_EDGE_PX + 100);
                let bytes = decoded.image.as_bytes(0).unwrap();
                assert!(bytes.len() <= (MAX_DECODE_EDGE_PX as usize) * 4 * 10 * 2);
            }
            _ => panic!("expected ready preview"),
        }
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
        assert!(matches!(store.status("a.png"), ImageStatus::Ready { .. }));
        assert!(matches!(store.status("b.png"), ImageStatus::Ready { .. }));
        store.clear();
        assert_eq!(store.take_retired().len(), 2);
        assert!(store.take_retired().is_empty());
    }
}
