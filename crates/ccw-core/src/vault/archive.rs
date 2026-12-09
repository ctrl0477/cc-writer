//! Whole-file snapshots and selection snippet archives stored as pure plain `.md` files.
//!
//! Layout inside `<vault>/.ccwriter/archives/<doc-key>/`:
//! - `index.toml` — lightweight metadata (labels, timestamps, source line ranges, excerpts)
//! - `files/<timestamp>[-<slug>].md` — whole-file snapshots (plain Markdown)
//! - `snippets/<timestamp>[-<slug>].md` — selection archives (plain Markdown)

use crate::buffer::TextBuffer;
use crate::vault::{Vault, VaultError, VaultTree, strip_md_extension};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const ARCHIVE_INDEX_VERSION: u32 = 1;
const EXCERPT_MAX_CHARS: usize = 140;

/// Metadata for a single whole-file Markdown snapshot stored in `files/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSnapshotEntry {
    pub id: String,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub word_count: usize,
    #[serde(default)]
    pub line_count: usize,
    #[serde(default)]
    pub excerpt: String,
}

impl FileSnapshotEntry {
    pub fn display_title(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            label.to_string()
        } else {
            format_archive_timestamp(&self.created_at)
        }
    }
}

/// Metadata for a single archived selection snippet stored in `snippets/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetArchiveEntry {
    pub id: String,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: String,
    #[serde(default = "default_line_one")]
    pub start_line: usize,
    #[serde(default = "default_line_one")]
    pub end_line: usize,
    #[serde(default)]
    pub word_count: usize,
    #[serde(default)]
    pub excerpt: String,
}

fn default_line_one() -> usize {
    1
}

impl SnippetArchiveEntry {
    pub fn display_title(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            label.to_string()
        } else if self.start_line == self.end_line {
            format!("Line {}", self.start_line)
        } else {
            format!("Lines {}–{}", self.start_line, self.end_line)
        }
    }

    pub fn line_range_label(&self) -> String {
        if self.start_line == self.end_line {
            format!("L{}", self.start_line)
        } else {
            format!("L{}–L{}", self.start_line, self.end_line)
        }
    }
}

/// Per-document archive manifest persisted at `<vault>/.ccwriter/archives/<doc-key>/index.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArchiveIndex {
    pub version: u32,
    pub snapshots: Vec<FileSnapshotEntry>,
    pub snippets: Vec<SnippetArchiveEntry>,
}

impl Default for ArchiveIndex {
    fn default() -> Self {
        Self {
            version: ARCHIVE_INDEX_VERSION,
            snapshots: Vec::new(),
            snippets: Vec::new(),
        }
    }
}

impl ArchiveIndex {
    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty() && self.snippets.is_empty()
    }

    pub fn total_count(&self) -> usize {
        self.snapshots.len() + self.snippets.len()
    }
}

pub fn doc_archive_dir(vault: &Vault, doc_key: &str) -> PathBuf {
    vault.archives_dir().join(doc_key)
}

pub fn doc_archive_index_path(vault: &Vault, doc_key: &str) -> PathBuf {
    doc_archive_dir(vault, doc_key).join("index.toml")
}

pub fn doc_snapshots_dir(vault: &Vault, doc_key: &str) -> PathBuf {
    doc_archive_dir(vault, doc_key).join("files")
}

pub fn doc_snippets_dir(vault: &Vault, doc_key: &str) -> PathBuf {
    doc_archive_dir(vault, doc_key).join("snippets")
}

/// Load `<vault>/.ccwriter/archives/<doc-key>/index.toml`, reconciling with plain `.md`
/// files present on disk (pruning removed files and discovering any untracked `.md` files).
pub fn load_archive_index(vault: &Vault, doc_key: &str) -> Result<ArchiveIndex, VaultError> {
    let index_path = doc_archive_index_path(vault, doc_key);
    let mut index: ArchiveIndex = if index_path.exists() {
        let raw = fs::read_to_string(&index_path)?;
        toml::from_str(&raw)?
    } else {
        ArchiveIndex::default()
    };

    let files_dir = doc_snapshots_dir(vault, doc_key);
    let snippets_dir = doc_snippets_dir(vault, doc_key);

    // Prune entries whose backing `.md` file no longer exists.
    index
        .snapshots
        .retain(|e| files_dir.join(&e.filename).is_file());
    index
        .snippets
        .retain(|e| snippets_dir.join(&e.filename).is_file());

    // Discover any plain `.md` files added externally into `files/` or `snippets/`.
    let tracked_snaps: HashSet<String> =
        index.snapshots.iter().map(|s| s.filename.clone()).collect();
    for (filename, content) in discover_untracked_md(&files_dir, &tracked_snaps) {
        index.snapshots.push(FileSnapshotEntry {
            id: uuid::Uuid::new_v4().to_string(),
            filename,
            label: None,
            created_at: Utc::now().to_rfc3339(),
            word_count: count_words(&content),
            line_count: count_lines(&content),
            excerpt: build_excerpt(&content),
        });
    }

    let tracked_snips: HashSet<String> =
        index.snippets.iter().map(|s| s.filename.clone()).collect();
    for (filename, content) in discover_untracked_md(&snippets_dir, &tracked_snips) {
        index.snippets.push(SnippetArchiveEntry {
            id: uuid::Uuid::new_v4().to_string(),
            filename,
            label: None,
            created_at: Utc::now().to_rfc3339(),
            start_line: 1,
            end_line: count_lines(&content).max(1),
            word_count: count_words(&content),
            excerpt: build_excerpt(&content),
        });
    }

    // Keep newest first.
    index
        .snapshots
        .sort_by(|a, b| b.created_at.cmp(&a.created_at));
    index
        .snippets
        .sort_by(|a, b| b.created_at.cmp(&a.created_at));

    Ok(index)
}

/// Persist `index.toml` atomically under `<vault>/.ccwriter/archives/<doc-key>/`.
pub fn save_archive_index(
    vault: &Vault,
    doc_key: &str,
    index: &ArchiveIndex,
) -> Result<(), VaultError> {
    let dir = doc_archive_dir(vault, doc_key);
    let index_path = doc_archive_index_path(vault, doc_key);
    if index.is_empty() {
        if index_path.exists() {
            let _ = fs::remove_file(&index_path);
        }
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    let content = toml::to_string_pretty(index)?;
    let tmp_path = dir.join(format!(".index.{}.tmp", uuid::Uuid::new_v4()));
    match fs::write(&tmp_path, &content).and_then(|()| fs::rename(&tmp_path, &index_path)) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            fs::write(&index_path, content)?;
            Ok(())
        }
    }
}

/// Save a whole-file plain `.md` snapshot under `files/<timestamp>[-<slug>].md`.
pub fn save_file_snapshot(
    vault: &Vault,
    doc_key: &str,
    content: &str,
    label: Option<&str>,
) -> Result<(FileSnapshotEntry, ArchiveIndex), VaultError> {
    let clean_label = normalize_label(label);
    let now = Utc::now();
    let files_dir = doc_snapshots_dir(vault, doc_key);
    fs::create_dir_all(&files_dir)?;

    let mut index = load_archive_index(vault, doc_key)?;
    let filename = unique_archive_filename(&files_dir, now, clean_label.as_deref());
    fs::write(files_dir.join(&filename), content)?;

    let entry = FileSnapshotEntry {
        id: uuid::Uuid::new_v4().to_string(),
        filename,
        label: clean_label,
        created_at: now.to_rfc3339(),
        word_count: count_words(content),
        line_count: count_lines(content),
        excerpt: build_excerpt(content),
    };

    index.snapshots.insert(0, entry.clone());
    save_archive_index(vault, doc_key, &index)?;
    Ok((entry, index))
}

/// Save a selection archive as an individual plain `.md` file under `snippets/<timestamp>[-<slug>].md`.
pub fn save_selection_snippet(
    vault: &Vault,
    doc_key: &str,
    content: &str,
    start_line_1based: usize,
    end_line_1based: usize,
    label: Option<&str>,
) -> Result<(SnippetArchiveEntry, ArchiveIndex), VaultError> {
    let clean_label = normalize_label(label);
    let now = Utc::now();
    let snippets_dir = doc_snippets_dir(vault, doc_key);
    fs::create_dir_all(&snippets_dir)?;

    let mut index = load_archive_index(vault, doc_key)?;
    let filename = unique_archive_filename(&snippets_dir, now, clean_label.as_deref());
    fs::write(snippets_dir.join(&filename), content)?;

    let s_line = start_line_1based.max(1);
    let e_line = end_line_1based.max(s_line);
    let entry = SnippetArchiveEntry {
        id: uuid::Uuid::new_v4().to_string(),
        filename,
        label: clean_label,
        created_at: now.to_rfc3339(),
        start_line: s_line,
        end_line: e_line,
        word_count: count_words(content),
        excerpt: build_excerpt(content),
    };

    index.snippets.insert(0, entry.clone());
    save_archive_index(vault, doc_key, &index)?;
    Ok((entry, index))
}

/// Read the raw plain `.md` content of a whole-file snapshot.
pub fn read_snapshot_content(
    vault: &Vault,
    doc_key: &str,
    entry: &FileSnapshotEntry,
) -> Result<String, VaultError> {
    let path = doc_snapshots_dir(vault, doc_key).join(&entry.filename);
    if !path.is_file() {
        return Err(VaultError::NotFound(entry.filename.clone()));
    }
    Ok(fs::read_to_string(path)?)
}

/// Read the raw plain `.md` content of an archived selection snippet.
pub fn read_snippet_content(
    vault: &Vault,
    doc_key: &str,
    entry: &SnippetArchiveEntry,
) -> Result<String, VaultError> {
    let path = doc_snippets_dir(vault, doc_key).join(&entry.filename);
    if !path.is_file() {
        return Err(VaultError::NotFound(entry.filename.clone()));
    }
    Ok(fs::read_to_string(path)?)
}

/// Rename the user label of a whole-file snapshot inside `index.toml`.
pub fn rename_snapshot_label(
    vault: &Vault,
    doc_key: &str,
    id: &str,
    new_label: Option<&str>,
) -> Result<ArchiveIndex, VaultError> {
    let mut index = load_archive_index(vault, doc_key)?;
    let Some(entry) = index.snapshots.iter_mut().find(|e| e.id == id) else {
        return Err(VaultError::NotFound(id.to_string()));
    };
    entry.label = normalize_label(new_label);
    save_archive_index(vault, doc_key, &index)?;
    Ok(index)
}

/// Rename the user label of a selection snippet inside `index.toml`.
pub fn rename_snippet_label(
    vault: &Vault,
    doc_key: &str,
    id: &str,
    new_label: Option<&str>,
) -> Result<ArchiveIndex, VaultError> {
    let mut index = load_archive_index(vault, doc_key)?;
    let Some(entry) = index.snippets.iter_mut().find(|e| e.id == id) else {
        return Err(VaultError::NotFound(id.to_string()));
    };
    entry.label = normalize_label(new_label);
    save_archive_index(vault, doc_key, &index)?;
    Ok(index)
}

/// Delete a whole-file snapshot `.md` file and remove its entry from `index.toml`.
pub fn delete_snapshot(vault: &Vault, doc_key: &str, id: &str) -> Result<ArchiveIndex, VaultError> {
    let mut index = load_archive_index(vault, doc_key)?;
    let Some(pos) = index.snapshots.iter().position(|e| e.id == id) else {
        return Err(VaultError::NotFound(id.to_string()));
    };
    let removed = index.snapshots.remove(pos);
    let path = doc_snapshots_dir(vault, doc_key).join(&removed.filename);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    save_archive_index(vault, doc_key, &index)?;
    Ok(index)
}

/// Delete a selection snippet `.md` file and remove its entry from `index.toml`.
pub fn delete_snippet(vault: &Vault, doc_key: &str, id: &str) -> Result<ArchiveIndex, VaultError> {
    let mut index = load_archive_index(vault, doc_key)?;
    let Some(pos) = index.snippets.iter().position(|e| e.id == id) else {
        return Err(VaultError::NotFound(id.to_string()));
    };
    let removed = index.snippets.remove(pos);
    let path = doc_snippets_dir(vault, doc_key).join(&removed.filename);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    save_archive_index(vault, doc_key, &index)?;
    Ok(index)
}

/// Suggest a clean default filename (without `.md`) for cloning a snapshot to a new note.
pub fn suggested_clone_name(source_rel_path: &str, entry: &FileSnapshotEntry) -> String {
    let base_name = source_rel_path
        .rsplit_once('/')
        .map(|(_, n)| n)
        .unwrap_or(source_rel_path);
    let stem = strip_md_extension(base_name);
    let stem = if stem.is_empty() { "note" } else { stem };

    if let Some(label) = entry
        .label
        .as_deref()
        .map(slugify)
        .filter(|s| !s.is_empty())
    {
        format!("{stem}-{label}")
    } else {
        format!("{stem}-snapshot")
    }
}

/// Clone a whole-file snapshot into a brand-new `.md` note in the vault (same parent directory
/// as `source_rel_path`). When `desired_name` is `None` or already taken, automatically appends
/// a numeric suffix (`-2`, `-3`, …) so cloning never fails on collision unless an explicit name
/// was provided and already exists.
pub fn clone_snapshot_to_new_file(
    vault: &Vault,
    doc_key: &str,
    source_rel_path: &str,
    entry: &FileSnapshotEntry,
    desired_name: Option<&str>,
) -> Result<PathBuf, VaultError> {
    let content = read_snapshot_content(vault, doc_key, entry)?;
    let parent_rel = VaultTree::parent_rel(source_rel_path);

    if let Some(explicit) = desired_name.map(str::trim).filter(|s| !s.is_empty()) {
        return vault.create_note(&parent_rel, explicit, &content);
    }

    let base = suggested_clone_name(source_rel_path, entry);
    match vault.create_note(&parent_rel, &base, &content) {
        Ok(path) => Ok(path),
        Err(VaultError::AlreadyExists(_)) => {
            for n in 2..=999 {
                let candidate = format!("{base}-{n}");
                match vault.create_note(&parent_rel, &candidate, &content) {
                    Ok(path) => return Ok(path),
                    Err(VaultError::AlreadyExists(_)) => continue,
                    Err(err) => return Err(err),
                }
            }
            Err(VaultError::AlreadyExists(base))
        }
        Err(err) => Err(err),
    }
}

/// Restore a whole-file snapshot into `buffer` as a single undoable edit step.
///
/// When `create_safety_snapshot` is `true`, automatically saves the buffer's current
/// content as a `"Pre-restore backup"` snapshot before overwriting so nothing is ever lost.
pub fn restore_snapshot_to_buffer(
    vault: &Vault,
    doc_key: &str,
    buffer: &mut TextBuffer,
    entry: &FileSnapshotEntry,
    create_safety_snapshot: bool,
) -> Result<(Option<FileSnapshotEntry>, ArchiveIndex), VaultError> {
    let snapshot_content = read_snapshot_content(vault, doc_key, entry)?;

    let safety = if create_safety_snapshot {
        let current_text = buffer.text();
        let (backup, _) =
            save_file_snapshot(vault, doc_key, &current_text, Some("Pre-restore backup"))?;
        Some(backup)
    } else {
        None
    };

    buffer.end_edit_group();
    let total_len = buffer.len_bytes();
    buffer.replace_range(0..total_len, &snapshot_content);
    buffer.end_edit_group();
    buffer.set_cursor(0);

    let refreshed_index = load_archive_index(vault, doc_key)?;
    Ok((safety, refreshed_index))
}

/// Format an RFC 3339 timestamp string into a concise local display string (`Dec 09, 14:30`).
pub fn format_archive_timestamp(rfc3339: &str) -> String {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|dt| {
            let local: DateTime<Local> = dt.with_timezone(&Local);
            local.format("%b %d, %H:%M").to_string()
        })
        .unwrap_or_else(|_| rfc3339.to_string())
}

fn normalize_label(label: Option<&str>) -> Option<String> {
    label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn unique_archive_filename(dir: &Path, now: DateTime<Utc>, label: Option<&str>) -> String {
    let ts = now.format("%Y-%m-%dT%H-%M-%S").to_string();
    let slug = label.map(slugify).filter(|s| !s.is_empty());
    let base = match slug {
        Some(s) => format!("{ts}-{s}"),
        None => ts,
    };

    let candidate = format!("{base}.md");
    if !dir.join(&candidate).exists() {
        return candidate;
    }
    for n in 2..=999 {
        let numbered = format!("{base}-{n}.md");
        if !dir.join(&numbered).exists() {
            return numbered;
        }
    }
    format!("{base}-{}.md", uuid::Uuid::new_v4())
}

fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(48));
    let mut last_dash = false;
    for ch in raw.chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn build_excerpt(text: &str) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= EXCERPT_MAX_CHARS {
        collapsed
    } else {
        let mut out: String = collapsed
            .chars()
            .take(EXCERPT_MAX_CHARS.saturating_sub(1))
            .collect();
        out.push('…');
        out
    }
}

fn discover_untracked_md(dir: &Path, tracked: &HashSet<String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        if tracked.contains(name) {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&path) {
            out.push((name.to_string(), content));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vault() -> (Vault, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ccw_archive_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        (Vault::new(&dir), dir)
    }

    #[test]
    fn snapshot_save_clone_restore_with_undo_and_safety_backup() {
        let (vault, dir) = temp_vault();
        vault
            .create_note("", "essay", "# Version 1\n\nOriginal paragraph.")
            .unwrap();
        let doc_key = vault.get_or_create_doc_key("essay.md").unwrap();

        let (snap, idx) = save_file_snapshot(
            &vault,
            &doc_key,
            "# Version 1\n\nOriginal paragraph.",
            Some("First Draft"),
        )
        .unwrap();
        assert_eq!(idx.snapshots.len(), 1);
        assert!(snap.filename.ends_with("-first-draft.md"));
        assert!(
            doc_snapshots_dir(&vault, &doc_key)
                .join(&snap.filename)
                .is_file()
        );

        // Clone to a new `.md` file inside the vault.
        let cloned_path =
            clone_snapshot_to_new_file(&vault, &doc_key, "essay.md", &snap, None).unwrap();
        assert!(cloned_path.exists());
        assert_eq!(
            fs::read_to_string(&cloned_path).unwrap(),
            "# Version 1\n\nOriginal paragraph."
        );

        // Edit the live buffer, then restore with safety snapshot enabled.
        let mut buf = TextBuffer::from_str("# Version 2\n\nRewritten opening.");
        let (safety, after_restore) =
            restore_snapshot_to_buffer(&vault, &doc_key, &mut buf, &snap, true).unwrap();
        assert!(safety.is_some());
        assert_eq!(after_restore.snapshots.len(), 2);
        assert_eq!(buf.text(), "# Version 1\n\nOriginal paragraph.");

        // Single undo restores Version 2 immediately!
        assert!(buf.undo());
        assert_eq!(buf.text(), "# Version 2\n\nRewritten opening.");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn selection_snippets_save_read_rename_delete_and_survive_note_rename() {
        let (vault, dir) = temp_vault();
        vault
            .create_note(
                "",
                "chapter",
                "Line one.\nFavorite metaphor here.\nLine three.",
            )
            .unwrap();
        let doc_key = vault.get_or_create_doc_key("chapter.md").unwrap();

        let (snip, idx) = save_selection_snippet(
            &vault,
            &doc_key,
            "Favorite metaphor here.",
            2,
            2,
            Some("Opening metaphor"),
        )
        .unwrap();
        assert_eq!(idx.snippets.len(), 1);
        assert_eq!(snip.line_range_label(), "L2");
        assert!(
            doc_snippets_dir(&vault, &doc_key)
                .join(&snip.filename)
                .is_file()
        );
        assert_eq!(
            read_snippet_content(&vault, &doc_key, &snip).unwrap(),
            "Favorite metaphor here."
        );

        // Rename snippet label.
        let renamed =
            rename_snippet_label(&vault, &doc_key, &snip.id, Some("Kept metaphor")).unwrap();
        assert_eq!(renamed.snippets[0].label.as_deref(), Some("Kept metaphor"));

        // Rename note in vault -> doc-key migrates and archive stays attached.
        vault.rename_entry("chapter.md", "chapter-renamed").unwrap();
        let migrated_key = vault
            .doc_key_for_path("chapter-renamed.md")
            .unwrap()
            .unwrap();
        assert_eq!(migrated_key, doc_key);
        let loaded = load_archive_index(&vault, &migrated_key).unwrap();
        assert_eq!(loaded.snippets.len(), 1);

        // Delete snippet cleans up the `.md` file and `index.toml`.
        let after_del = delete_snippet(&vault, &migrated_key, &snip.id).unwrap();
        assert!(after_del.is_empty());
        assert!(
            !doc_snippets_dir(&vault, &migrated_key)
                .join(&snip.filename)
                .exists()
        );
        assert!(!doc_archive_index_path(&vault, &migrated_key).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_second_snapshots_and_external_file_reconciliation() {
        let (vault, dir) = temp_vault();
        let doc_key = vault.get_or_create_doc_key("notes.md").unwrap();

        let (s1, _) = save_file_snapshot(&vault, &doc_key, "Draft A", Some("Checkpoint")).unwrap();
        let (s2, idx) =
            save_file_snapshot(&vault, &doc_key, "Draft B", Some("Checkpoint")).unwrap();
        assert_ne!(s1.filename, s2.filename);
        assert_eq!(idx.snapshots.len(), 2);

        // Externally drop a plain `.md` snapshot into `files/` and remove `s1`.
        fs::remove_file(doc_snapshots_dir(&vault, &doc_key).join(&s1.filename)).unwrap();
        fs::write(
            doc_snapshots_dir(&vault, &doc_key).join("2026-01-01T00-00-00-external.md"),
            "External backup",
        )
        .unwrap();

        let reconciled = load_archive_index(&vault, &doc_key).unwrap();
        assert_eq!(reconciled.snapshots.len(), 2);
        assert!(
            reconciled
                .snapshots
                .iter()
                .any(|s| s.filename == "2026-01-01T00-00-00-external.md")
        );
        assert!(!reconciled.snapshots.iter().any(|s| s.id == s1.id));

        let _ = fs::remove_dir_all(&dir);
    }
}
