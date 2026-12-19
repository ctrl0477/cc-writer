//! Resolution of Markdown image references (`![alt](path)`) to files on disk.
//!
//! Local paths are tried relative to the note's folder first, then relative to the
//! vault root, then as absolute paths (`/…` or `file://…`). Remote URLs and data URIs
//! are never fetched; callers treat them as "not previewable".

use std::path::{Path, PathBuf};

/// Returns `true` for URLs the editor must not fetch (`https://`, `data:`, protocol-relative, …).
pub fn is_remote_image_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("data:")
        || lower.starts_with("//")
        || (lower.contains("://") && !lower.starts_with("file://"))
}

/// Decode `%XX` escapes in a Markdown destination (e.g. `Screenshot%20Demo.png`).
/// Invalid escapes are kept literally so odd file names still resolve.
pub fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strip a case-insensitive `file://` (or `file://localhost`) prefix from a local image URL.
fn strip_file_url_prefix(raw: &str) -> &str {
    // Compare raw bytes so a multi-byte character near the start never splits a `&str` slice.
    let Some(rest) = strip_ascii_prefix_ci(raw, "file://") else {
        return raw;
    };
    // Keep the leading `/` of the absolute path after `localhost`.
    if strip_ascii_prefix_ci(rest, "localhost/").is_some() {
        return &rest["localhost".len()..];
    }
    rest
}

/// Strip an ASCII `prefix` (case-insensitive) without slicing inside a UTF-8 character.
fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.as_bytes().get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix.as_bytes()) {
        // `prefix` is ASCII, so its length is a char boundary in `s` once the bytes match.
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Candidate file locations for a local image reference, in lookup order.
///
/// Returns an empty list for remote URLs. Duplicate candidates are removed.
pub fn image_path_candidates(
    url: &str,
    note_dir: Option<&Path>,
    vault_root: Option<&Path>,
) -> Vec<PathBuf> {
    let trimmed = url.trim();
    if trimmed.is_empty() || is_remote_image_url(trimmed) {
        return Vec::new();
    }
    let decoded = percent_decode_path(strip_file_url_prefix(trimmed));
    let raw = Path::new(&decoded);

    let mut out: Vec<PathBuf> = Vec::new();
    if raw.is_absolute() {
        out.push(raw.to_path_buf());
    } else {
        for base in [note_dir, vault_root].into_iter().flatten() {
            let candidate = base.join(raw);
            if !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out
}

/// First candidate that exists as a regular file, if any.
pub fn resolve_local_image(
    url: &str,
    note_dir: Option<&Path>,
    vault_root: Option<&Path>,
) -> Option<PathBuf> {
    image_path_candidates(url, note_dir, vault_root)
        .into_iter()
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Unique scratch directory removed on drop (no extra dev-dependency needed).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ccw-images-{tag}-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn remote_and_data_urls_are_not_local() {
        assert!(is_remote_image_url("https://example.com/a.png"));
        assert!(is_remote_image_url("HTTP://example.com/a.png"));
        assert!(is_remote_image_url("data:image/png;base64,AAAA"));
        assert!(is_remote_image_url("//cdn.example.com/a.png"));
        assert!(!is_remote_image_url("images/a.png"));
        assert!(!is_remote_image_url("file:///tmp/a.png"));
        assert!(image_path_candidates("https://x/y.png", None, None).is_empty());
    }

    #[test]
    fn percent_escapes_decode_and_invalid_ones_survive() {
        assert_eq!(
            percent_decode_path("Screenshot%20Demo%201.png"),
            "Screenshot Demo 1.png"
        );
        assert_eq!(percent_decode_path("100%.png"), "100%.png");
        assert_eq!(percent_decode_path("a%zzb.png"), "a%zzb.png");
    }

    #[test]
    fn multibyte_paths_near_the_prefix_do_not_panic() {
        for url in [
            "ab写真.png",
            "abcdef写真.png",
            "file://写真.png",
            "file://ab写真.png",
        ] {
            let _ = image_path_candidates(url, Some(Path::new("/vault")), None);
        }
        assert_eq!(strip_file_url_prefix("ab写真.png"), "ab写真.png");
        assert_eq!(strip_file_url_prefix("file://ab写真.png"), "ab写真.png");
        assert_eq!(
            strip_file_url_prefix("FILE://localhost/写真.png"),
            "/写真.png"
        );
    }

    #[test]
    fn relative_paths_try_note_folder_then_vault_root() {
        let dir = Scratch::new("rel");
        let vault = dir.path();
        let note_dir = vault.join("chapters");
        fs::create_dir_all(vault.join("images")).unwrap();
        fs::create_dir_all(&note_dir).unwrap();
        fs::write(vault.join("images/cover.png"), b"x").unwrap();

        // Only present under the vault root: resolves from the root.
        let found = resolve_local_image("images/cover.png", Some(&note_dir), Some(vault));
        assert_eq!(found, Some(vault.join("images/cover.png")));

        // Note-relative file wins over a same-named vault-root file.
        fs::create_dir_all(note_dir.join("images")).unwrap();
        fs::write(note_dir.join("images/cover.png"), b"y").unwrap();
        let found = resolve_local_image("images/cover.png", Some(&note_dir), Some(vault));
        assert_eq!(found, Some(note_dir.join("images/cover.png")));
    }

    #[test]
    fn missing_files_resolve_to_none_and_directories_do_not_count() {
        let dir = Scratch::new("missing");
        fs::create_dir_all(dir.path().join("pics.png")).unwrap();
        assert_eq!(
            resolve_local_image("nope.png", Some(dir.path()), None),
            None
        );
        assert_eq!(
            resolve_local_image("pics.png", Some(dir.path()), None),
            None
        );
    }

    #[test]
    fn encoded_names_and_absolute_paths_resolve() {
        let dir = Scratch::new("enc");
        let file = dir.path().join("Screenshot Demo 1.png");
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            resolve_local_image("Screenshot%20Demo%201.png", Some(dir.path()), None),
            Some(file.clone())
        );
        let abs = file.to_string_lossy().to_string();
        assert_eq!(resolve_local_image(&abs, None, None), Some(file.clone()));
        let file_url = format!("file://{abs}");
        assert_eq!(
            resolve_local_image(&file_url, None, None),
            Some(file.clone())
        );
        let upper_url = format!("FILE://{abs}");
        assert_eq!(
            resolve_local_image(&upper_url, None, None),
            Some(file.clone())
        );
        let localhost_url = format!("file://localhost{abs}");
        assert_eq!(resolve_local_image(&localhost_url, None, None), Some(file));
    }
}
