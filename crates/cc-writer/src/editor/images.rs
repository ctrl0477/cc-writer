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
use image::{DynamicImage, Frame, ImageReader};

/// Longest edge kept in memory for a preview; larger photos are downscaled once at decode time.
const MAX_DECODE_EDGE_PX: u32 = 2048;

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
}

/// Per-editor cache of decoded image previews.
#[derive(Default)]
pub struct ImagePreviewStore {
    roots: ImageRoots,
    files: HashMap<PathBuf, CachedFile>,
    /// Images replaced or dropped from the cache; the canvas releases their GPU tiles.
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

        let fresh = self
            .files
            .get(&path)
            .is_some_and(|cached| cached.stamp == stamp);
        if !fresh {
            let decoded = decode_file(&path);
            if let Some(old) = self.files.insert(
                path.clone(),
                CachedFile {
                    stamp,
                    decoded: decoded.clone(),
                },
            ) && let Some(old_decoded) = old.decoded
            {
                self.retired.push(old_decoded.image);
            }
        }

        match self.files.get(&path).and_then(|c| c.decoded.clone()) {
            Some(decoded) => ImageStatus::Ready { decoded, path },
            None => ImageStatus::Unreadable { path },
        }
    }

    /// Drain images that left the cache since the last call.
    pub fn take_retired(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired)
    }
}

/// Decode a file into BGRA pixels (gpui's native layout). `None` when the format is unsupported or corrupt.
fn decode_file(path: &Path) -> Option<DecodedImage> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let decoded: DynamicImage = reader.decode().ok()?;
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
    for pixel in rgba.chunks_exact_mut(4) {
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

    /// Unique scratch directory removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir()
                .join(format!("ccw_preview_{tag}_{}_{nanos}", std::process::id()));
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
}
