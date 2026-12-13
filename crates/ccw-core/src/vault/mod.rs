//! Multi-vault registry, `.ccwriter/` metadata & `<doc-key>` migration,
//! recursive `.md` tree indexing, safe CRUD (macOS Trash), FSEvents watching,
//! fuzzy file finding, and deterministic side pane visibility controller.

pub mod archive;
pub mod comments;
pub mod fuzzy;
pub mod ignores;
pub mod images;
pub mod onboarding;
pub mod pane;
pub mod tree;
pub mod watcher;

#[cfg(test)]
mod tests;

pub use archive::{
    ArchiveIndex, FileSnapshotEntry, SnippetArchiveEntry, clone_snapshot_to_new_file,
    delete_snapshot, delete_snippet, doc_archive_dir, doc_archive_index_path, doc_snapshots_dir,
    doc_snippets_dir, format_archive_timestamp, load_archive_index, read_snapshot_content,
    read_snippet_content, rename_snapshot_label, rename_snippet_label, restore_snapshot_to_buffer,
    save_archive_index, save_file_snapshot, save_selection_snippet, suggested_clone_name,
};
pub use comments::{
    ANCHOR_CONTEXT_CHARS, CommentAnchor, CommentRecord, CommentSidecar, DocumentComments,
    LiveComment, comment_sidecar_path, default_line_anchor_range, load_comments_sidecar,
    reanchor_in_text, save_comments_sidecar,
};
pub use fuzzy::{FuzzyFileFinder, FuzzyFileMatch};
pub use ignores::{
    IGNORES_SIDECAR_VERSION, ProofIgnoresSidecar, load_proof_ignores, proof_ignores_path,
    save_proof_ignores,
};
pub use images::{
    image_path_candidates, is_remote_image_url, percent_decode_path, resolve_local_image,
};
pub use onboarding::{ONBOARDING_NOTE_CONTENT, ONBOARDING_NOTE_FILENAME, ONBOARDING_NOTE_NAME};
pub use pane::{
    DEFAULT_PANE_WIDTH_PX, LEGACY_DEFAULT_PANE_WIDTH_PX, MAX_PANE_WIDTH_PX, MIN_PANE_WIDTH_PX,
    PaneController, PaneEffect, PaneEvent, PaneSide, PaneVisibility, RightTab, clamp_pane_width,
};
pub use tree::{
    NoteEntry, VaultNode, VaultNodeKind, VaultTree, VisibleTreeRow, is_image_file_name,
    is_markdown_file_name, strip_md_extension,
};
pub use watcher::{
    AsyncEventReceiver, VaultWatchEvent, VaultWatcher, classify_notify_event, is_ignored_vault_path,
};

use crate::config::{AppConfig, AppState, LibrarySortOrder, VaultEntry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

pub const CCWRITER_DIR_NAME: &str = ".ccwriter";

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("invalid entry name: '{0}'")]
    InvalidName(String),
    #[error("path escapes vault root: {0}")]
    PathEscapesVault(String),
    #[error("entry already exists: {0}")]
    AlreadyExists(String),
    #[error("entry not found: {0}")]
    NotFound(String),
    #[error("cannot move folder into itself or a descendant")]
    MoveIntoSelf,
    #[error(
        "'{0}' has leftover comments or archives from a removed note; remove them from .ccwriter first"
    )]
    MetadataConflict(String),
    #[error("vault '{0}' is already registered")]
    VaultAlreadyRegistered(String),
    #[error("vault '{0}' not found")]
    VaultNotFound(String),
    #[error("failed to move to macOS Trash: {0}")]
    Trash(String),
    #[error("filesystem watcher error: {0}")]
    Watch(#[from] notify::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse vault.toml: {0}")]
    TomlParse(#[from] toml::de::Error),
    #[error("failed to serialize vault.toml: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
}

/// Persisted metadata inside `<vault>/.ccwriter/vault.toml`.
///
/// Maps normalized vault-relative POSIX paths (e.g. `"chapters/intro.md"`) to stable
/// UUID `<doc-key>` identifiers so sidecar comments and archives stay attached across
/// in-app renames and moves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultMetadata {
    pub doc_keys: BTreeMap<String, String>,
    /// Last-opened Unix timestamps (milliseconds) keyed by normalized vault-relative
    /// POSIX path (notes and folders) for recency-first Library sorting.
    pub last_opened: BTreeMap<String, u64>,
}

/// Handle to a single CC Writer vault directory on disk.
#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
}

impl Vault {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ccwriter_dir(&self) -> PathBuf {
        self.root.join(CCWRITER_DIR_NAME)
    }

    pub fn vault_toml_path(&self) -> PathBuf {
        self.ccwriter_dir().join("vault.toml")
    }

    pub fn comments_dir(&self) -> PathBuf {
        self.ccwriter_dir().join("comments")
    }

    pub fn archives_dir(&self) -> PathBuf {
        self.ccwriter_dir().join("archives")
    }

    pub fn ignores_dir(&self) -> PathBuf {
        self.ccwriter_dir().join("ignores")
    }

    pub fn dictionary_path(&self) -> PathBuf {
        self.ccwriter_dir().join("dictionary.txt")
    }

    /// Create `<vault>/.ccwriter/` on demand.
    pub fn ensure_metadata_dir(&self) -> Result<PathBuf, VaultError> {
        let dir = self.ccwriter_dir();
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Load `<vault>/.ccwriter/vault.toml`, returning an empty default if it doesn't exist yet.
    pub fn load_metadata(&self) -> Result<VaultMetadata, VaultError> {
        let path = self.vault_toml_path();
        if !path.exists() {
            return Ok(VaultMetadata::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Persist `<vault>/.ccwriter/vault.toml` atomically (creating `.ccwriter/` on demand).
    pub fn save_metadata(&self, meta: &VaultMetadata) -> Result<(), VaultError> {
        let dir = self.ensure_metadata_dir()?;
        let path = self.vault_toml_path();
        let content = toml::to_string_pretty(meta)?;
        let tmp_path = dir.join(format!(".vault.{}.tmp", uuid::Uuid::new_v4()));
        match fs::write(&tmp_path, &content).and_then(|()| fs::rename(&tmp_path, &path)) {
            Ok(()) => Ok(()),
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
                fs::write(&path, content)?;
                Ok(())
            }
        }
    }

    /// Look up the `<doc-key>` for a vault-relative note path if one exists.
    /// Falls back to a case-insensitive lookup for macOS APFS casing consistency.
    pub fn doc_key_for_path(&self, rel_path: &str) -> Result<Option<String>, VaultError> {
        let norm = normalize_rel_path(rel_path)?;
        let meta = self.load_metadata()?;
        if let Some(key) = meta.doc_keys.get(&norm) {
            return Ok(Some(key.clone()));
        }
        Ok(meta
            .doc_keys
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&norm))
            .map(|(_, v)| v.clone()))
    }

    /// Return the existing `<doc-key>` for `rel_path`, or mint and persist a new UUID key.
    pub fn get_or_create_doc_key(&self, rel_path: &str) -> Result<String, VaultError> {
        let norm = normalize_rel_path(rel_path)?;
        let mut meta = self.load_metadata()?;
        if let Some(existing) = meta.doc_keys.get(&norm) {
            return Ok(existing.clone());
        }
        if let Some((_, existing)) = meta
            .doc_keys
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&norm))
        {
            return Ok(existing.clone());
        }
        let key = uuid::Uuid::new_v4().to_string();
        meta.doc_keys.insert(norm, key.clone());
        self.save_metadata(&meta)?;
        Ok(key)
    }

    /// Convert an absolute path inside this vault into a normalized POSIX relative path.
    pub fn rel_path_of(&self, abs_path: &Path) -> Option<String> {
        if let Ok(rel) = abs_path.strip_prefix(&self.root) {
            return path_to_posix_string(rel);
        }
        let canon_root = fs::canonicalize(&self.root).ok()?;
        let canon_abs = fs::canonicalize(abs_path).ok()?;
        let rel = canon_abs.strip_prefix(&canon_root).ok()?;
        path_to_posix_string(rel)
    }

    /// Record a `last_opened` timestamp (in Unix milliseconds) for a vault-relative note or folder
    /// path in `<vault>/.ccwriter/vault.toml`.
    pub fn record_last_opened(&self, rel_path: &str, timestamp_ms: u64) -> Result<(), VaultError> {
        let norm = normalize_rel_path(rel_path)?;
        if norm.is_empty() {
            return Ok(());
        }
        let mut meta = self.load_metadata()?;
        meta.last_opened.insert(norm, timestamp_ms);
        self.save_metadata(&meta)?;
        Ok(())
    }

    /// Scan the vault directory into a [`VaultTree`] + flat note index, sorted by the default
    /// [`LibrarySortOrder`] (recently opened first).
    pub fn scan_tree(&self) -> Result<VaultTree, VaultError> {
        self.scan_tree_sorted(LibrarySortOrder::default())
    }

    /// Scan the vault directory into a [`VaultTree`] + flat note index sorted by `order`.
    pub fn scan_tree_sorted(&self, order: LibrarySortOrder) -> Result<VaultTree, VaultError> {
        let mut tree = VaultTree::scan(&self.root)?;
        let last_opened = if order == LibrarySortOrder::RecentlyOpened {
            self.load_metadata()
                .map(|m| m.last_opened)
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        tree.sort(order, &last_opened);
        Ok(tree)
    }

    /// Create `Onboarding.md` at the vault root if it does not already exist.
    ///
    /// Returns `(path, created)` where `created` is `true` if a new file was written and
    /// `false` if `Onboarding.md` already existed. Never overwrites an existing file.
    pub fn ensure_onboarding_note(&self) -> Result<(PathBuf, bool), VaultError> {
        let target = self.root.join(ONBOARDING_NOTE_FILENAME);
        if target.exists() {
            return Ok((target, false));
        }
        let created = self.create_note("", ONBOARDING_NOTE_NAME, ONBOARDING_NOTE_CONTENT)?;
        Ok((created, true))
    }

    /// Create a new `.md` note inside `parent_rel` (`""` for vault root).
    /// Automatically appends `.md` if missing.
    pub fn create_note(
        &self,
        parent_rel: &str,
        name: &str,
        initial_content: &str,
    ) -> Result<PathBuf, VaultError> {
        let clean_name = validate_entry_name(name)?;
        let file_name = if is_markdown_file_name(&clean_name) {
            clean_name
        } else {
            format!("{clean_name}.md")
        };

        let parent_abs = self.resolve_rel_dir(parent_rel)?;
        let target_abs = parent_abs.join(&file_name);
        if target_abs.exists() {
            return Err(VaultError::AlreadyExists(file_name));
        }
        fs::create_dir_all(&parent_abs)?;
        fs::write(&target_abs, initial_content)?;
        Ok(target_abs)
    }

    /// Create a new subfolder inside `parent_rel` (`""` for vault root).
    pub fn create_folder(&self, parent_rel: &str, name: &str) -> Result<PathBuf, VaultError> {
        let clean_name = validate_entry_name(name)?;
        let parent_abs = self.resolve_rel_dir(parent_rel)?;
        let target_abs = parent_abs.join(&clean_name);
        if target_abs.exists() {
            return Err(VaultError::AlreadyExists(clean_name));
        }
        fs::create_dir_all(&target_abs)?;
        Ok(target_abs)
    }

    /// Rename a note or folder in-place and migrate any `<doc-key>` mappings in `vault.toml`.
    pub fn rename_entry(&self, rel_path: &str, new_name: &str) -> Result<PathBuf, VaultError> {
        let old_norm = normalize_rel_path(rel_path)?;
        if old_norm.is_empty() {
            return Err(VaultError::InvalidName(new_name.to_string()));
        }
        let old_abs = self.resolve_existing_rel(&old_norm)?;
        let is_file = old_abs.is_file();

        let clean_new = validate_entry_name(new_name)?;
        // Notes always keep a `.md` extension; image assets keep an image extension so a
        // rename never turns `photo.png` into `photo.png.md` (or drops the type entirely).
        let final_name = if is_file && is_image_file_name(&old_norm) {
            if is_image_file_name(&clean_new) {
                clean_new
            } else {
                let stem = clean_new.trim_end_matches('.');
                let base = if stem.is_empty() {
                    clean_new.as_str()
                } else {
                    stem
                };
                let old_ext = Path::new(&old_norm)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default();
                format!("{base}.{old_ext}")
            }
        } else if is_file && !is_markdown_file_name(&clean_new) {
            format!("{clean_new}.md")
        } else {
            clean_new
        };

        let parent_rel = VaultTree::parent_rel(&old_norm);
        let new_norm = if parent_rel.is_empty() {
            final_name.clone()
        } else {
            format!("{parent_rel}/{final_name}")
        };

        if new_norm == old_norm {
            return Ok(old_abs);
        }

        let new_abs = self.resolve_rel_unchecked(&new_norm)?;
        let is_case_only_rename = old_norm.eq_ignore_ascii_case(&new_norm);
        if new_abs.exists() && !is_case_only_rename {
            return Err(VaultError::AlreadyExists(new_norm));
        }

        // Plan the metadata re-key before touching disk so conflicts abort cleanly.
        let plan = self.plan_metadata_remap(&old_norm, &new_norm, !is_file)?;
        rename_on_disk(&old_abs, &new_abs, is_case_only_rename)?;
        if let Err(err) = self.apply_metadata_plan(plan) {
            let _ = rename_on_disk(&new_abs, &old_abs, is_case_only_rename);
            return Err(err);
        }
        Ok(new_abs)
    }

    /// Move a note or folder into `dest_folder_rel` (`""` for vault root) and migrate `<doc-key>`s.
    pub fn move_entry(&self, src_rel: &str, dest_folder_rel: &str) -> Result<PathBuf, VaultError> {
        let src_norm = normalize_rel_path(src_rel)?;
        if src_norm.is_empty() {
            return Err(VaultError::NotFound(src_rel.to_string()));
        }
        let dest_dir_norm = if dest_folder_rel.trim().is_empty() {
            String::new()
        } else {
            normalize_rel_path(dest_folder_rel)?
        };

        // Guard against moving a folder into itself or a descendant (case-insensitive for APFS).
        if !dest_dir_norm.is_empty() && is_same_or_descendant_ci(&src_norm, &dest_dir_norm) {
            return Err(VaultError::MoveIntoSelf);
        }

        let src_abs = self.resolve_existing_rel(&src_norm)?;
        let is_dir = src_abs.is_dir();
        let entry_name = src_norm
            .rsplit_once('/')
            .map(|(_, n)| n)
            .unwrap_or(&src_norm);
        let new_norm = if dest_dir_norm.is_empty() {
            entry_name.to_string()
        } else {
            format!("{dest_dir_norm}/{entry_name}")
        };

        if new_norm.eq_ignore_ascii_case(&src_norm) {
            return Ok(src_abs);
        }

        let dest_dir_abs = self.resolve_rel_dir(&dest_dir_norm)?;
        if !dest_dir_abs.is_dir() {
            return Err(VaultError::NotFound(dest_dir_norm));
        }

        let dest_abs = dest_dir_abs.join(entry_name);
        if dest_abs.exists() {
            return Err(VaultError::AlreadyExists(new_norm));
        }

        // Sidecars (comments, archives, ignores) are keyed by `<doc-key>`, so moving the
        // `vault.toml` mapping is what carries them along; no sidecar file is rewritten.
        let plan = self.plan_metadata_remap(&src_norm, &new_norm, is_dir)?;
        fs::rename(&src_abs, &dest_abs)?;
        if let Err(err) = self.apply_metadata_plan(plan) {
            let _ = fs::rename(&dest_abs, &src_abs);
            return Err(err);
        }
        Ok(dest_abs)
    }

    /// Safely move a note or folder to the macOS Trash via Finder/trash semantics.
    pub fn delete_to_trash(&self, rel_path: &str) -> Result<(), VaultError> {
        let norm = normalize_rel_path(rel_path)?;
        if norm.is_empty() {
            return Err(VaultError::InvalidName(rel_path.to_string()));
        }
        let abs = self.resolve_existing_rel(&norm)?;
        trash::delete(&abs).map_err(|e| VaultError::Trash(e.to_string()))?;
        Ok(())
    }

    /// Resolve an existing file or folder relative to `current_dir_rel`, also checking `.md`
    /// when `raw_input` omits the Markdown extension.
    pub fn resolve_existing_target(
        &self,
        current_dir_rel: &str,
        raw_input: &str,
    ) -> Result<String, VaultError> {
        let (parent_rel, leaf_name) = resolve_relative_vault_target(current_dir_rel, raw_input)?;
        let candidate = if parent_rel.is_empty() {
            leaf_name
        } else {
            format!("{parent_rel}/{leaf_name}")
        };
        if self.resolve_rel_unchecked(&candidate)?.exists() {
            return Ok(candidate);
        }
        if !is_markdown_file_name(&candidate) {
            let candidate_md = format!("{candidate}.md");
            if self.resolve_rel_unchecked(&candidate_md)?.exists() {
                return Ok(candidate_md);
            }
        }
        Err(VaultError::NotFound(candidate))
    }

    /// Compute the `vault.toml` contents after `old_rel` moves to `new_rel` (a note or folder,
    /// including every descendant). Returns `None` when no metadata needs to change.
    ///
    /// Runs before any file is moved so that a conflict aborts with nothing changed on disk.
    /// Fails with [`VaultError::MetadataConflict`] when a displaced destination path still owns
    /// sidecar data (comments, archives, proof ignores) from a note that no longer exists.
    fn plan_metadata_remap(
        &self,
        old_rel: &str,
        new_rel: &str,
        is_dir: bool,
    ) -> Result<Option<VaultMetadata>, VaultError> {
        if !self.vault_toml_path().exists() {
            return Ok(None);
        }
        let meta = self.load_metadata()?;
        let is_case_only = old_rel.eq_ignore_ascii_case(new_rel);

        let moved_doc_keys: Vec<(String, String)> = meta
            .doc_keys
            .keys()
            .filter_map(|k| remap_rel_path(k, old_rel, new_rel).map(|to| (k.clone(), to)))
            .collect();
        let moved_last_opened: Vec<(String, String)> = meta
            .last_opened
            .keys()
            .filter_map(|k| remap_rel_path(k, old_rel, new_rel).map(|to| (k.clone(), to)))
            .collect();

        // Entries whose path is not moving but sits on (or under, for folders) the destination
        // path are stale leftovers from a note deleted or renamed outside the app. Overwriting
        // or shadowing them is only safe when no sidecar data still hangs off their `<doc-key>`.
        let moved_from: HashSet<&str> = moved_doc_keys.iter().map(|(f, _)| f.as_str()).collect();
        let sits_at_destination = |path: &str| -> bool {
            if is_case_only {
                return false;
            }
            if is_dir {
                is_same_or_descendant_ci(new_rel, path)
            } else {
                path.eq_ignore_ascii_case(new_rel)
            }
        };

        let displaced_doc_keys: Vec<String> = meta
            .doc_keys
            .keys()
            .filter(|path| !moved_from.contains(path.as_str()) && sits_at_destination(path))
            .cloned()
            .collect();
        for path in &displaced_doc_keys {
            if let Some(key) = meta.doc_keys.get(path)
                && self.has_orphan_sidecar_data(key)
            {
                return Err(VaultError::MetadataConflict(path.clone()));
            }
        }

        let moved_opened_from: HashSet<&str> =
            moved_last_opened.iter().map(|(f, _)| f.as_str()).collect();
        let displaced_last_opened: Vec<String> = meta
            .last_opened
            .keys()
            .filter(|path| !moved_opened_from.contains(path.as_str()) && sits_at_destination(path))
            .cloned()
            .collect();

        if moved_doc_keys.is_empty()
            && moved_last_opened.is_empty()
            && displaced_doc_keys.is_empty()
            && displaced_last_opened.is_empty()
        {
            return Ok(None);
        }

        let mut next = meta.clone();
        for (from, _) in &moved_doc_keys {
            next.doc_keys.remove(from);
        }
        for path in &displaced_doc_keys {
            next.doc_keys.remove(path);
        }
        for (from, to) in &moved_doc_keys {
            if let Some(key) = meta.doc_keys.get(from) {
                next.doc_keys.insert(to.clone(), key.clone());
            }
        }

        for (from, _) in &moved_last_opened {
            next.last_opened.remove(from);
        }
        for path in &displaced_last_opened {
            next.last_opened.remove(path);
        }
        for (from, to) in &moved_last_opened {
            if let Some(ts) = meta.last_opened.get(from) {
                next.last_opened.insert(to.clone(), *ts);
            }
        }

        Ok(Some(next))
    }

    /// Persist a plan produced by [`Self::plan_metadata_remap`]. `None` is a no-op.
    fn apply_metadata_plan(&self, plan: Option<VaultMetadata>) -> Result<(), VaultError> {
        match plan {
            Some(meta) => self.save_metadata(&meta),
            None => Ok(()),
        }
    }

    /// `true` when a `<doc-key>` still has comments, archives, or proof ignores on disk.
    /// Unreadable archive manifests conservatively count as data so nothing is ever lost.
    fn has_orphan_sidecar_data(&self, doc_key: &str) -> bool {
        if comment_sidecar_path(self, doc_key).exists()
            || proof_ignores_path(self, doc_key).exists()
        {
            return true;
        }
        if !doc_archive_dir(self, doc_key).exists() {
            return false;
        }
        match load_archive_index(self, doc_key) {
            Ok(index) => !index.is_empty(),
            Err(_) => true,
        }
    }

    fn resolve_rel_dir(&self, parent_rel: &str) -> Result<PathBuf, VaultError> {
        if parent_rel.trim().is_empty() {
            return Ok(self.root.clone());
        }
        let norm = normalize_rel_path(parent_rel)?;
        self.resolve_rel_unchecked(&norm)
    }

    fn resolve_existing_rel(&self, norm_rel: &str) -> Result<PathBuf, VaultError> {
        let abs = self.resolve_rel_unchecked(norm_rel)?;
        if !abs.exists() {
            return Err(VaultError::NotFound(norm_rel.to_string()));
        }
        Ok(abs)
    }

    fn resolve_rel_unchecked(&self, norm_rel: &str) -> Result<PathBuf, VaultError> {
        let mut out = self.root.clone();
        for seg in norm_rel.split('/').filter(|s| !s.is_empty()) {
            if seg == "." || seg == ".." || seg.starts_with('.') {
                return Err(VaultError::PathEscapesVault(norm_rel.to_string()));
            }
            out.push(seg);
        }
        Ok(out)
    }
}

/// Register an existing directory as a vault in `config`.
pub fn register_vault(
    config: &mut AppConfig,
    name: String,
    path: PathBuf,
) -> Result<VaultEntry, VaultError> {
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return Err(VaultError::InvalidName(name));
    }
    let resolved_path = fs::canonicalize(&path).unwrap_or(path);
    if !resolved_path.is_dir() {
        return Err(VaultError::NotFound(resolved_path.display().to_string()));
    }
    if config
        .vaults
        .iter()
        .any(|v| v.name.eq_ignore_ascii_case(&trimmed) || v.path == resolved_path)
    {
        return Err(VaultError::VaultAlreadyRegistered(trimmed));
    }

    let entry = VaultEntry {
        name: trimmed.clone(),
        path: resolved_path,
    };
    config.vaults.push(entry.clone());
    if config.default_vault.is_none() {
        config.default_vault = Some(trimmed);
    }
    Ok(entry)
}

/// Create a new vault directory (and `.ccwriter/` metadata folder) on disk and register it.
pub fn create_vault(
    config: &mut AppConfig,
    name: String,
    path: PathBuf,
) -> Result<VaultEntry, VaultError> {
    fs::create_dir_all(&path)?;
    let vault = Vault::new(&path);
    vault.ensure_metadata_dir()?;
    register_vault(config, name, path)
}

/// Remove a vault from `config` without deleting any files on disk.
pub fn remove_vault(
    config: &mut AppConfig,
    state: &mut AppState,
    name: &str,
) -> Result<(), VaultError> {
    let idx = config
        .vaults
        .iter()
        .position(|v| v.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| VaultError::VaultNotFound(name.to_string()))?;

    let removed = config.vaults.remove(idx);
    if config
        .default_vault
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(&removed.name))
    {
        config.default_vault = config.vaults.first().map(|v| v.name.clone());
    }
    if state
        .active_vault
        .as_deref()
        .is_some_and(|a| a.eq_ignore_ascii_case(&removed.name))
    {
        state.active_vault = config.default_vault.clone();
    }
    Ok(())
}

/// Set the default vault by name (case-insensitive).
pub fn set_default_vault(config: &mut AppConfig, name: &str) -> Result<(), VaultError> {
    let entry = find_vault_by_name(config, name)
        .ok_or_else(|| VaultError::VaultNotFound(name.to_string()))?;
    config.default_vault = Some(entry.name.clone());
    Ok(())
}

/// Find a registered vault by name (case-insensitive).
pub fn find_vault_by_name<'a>(config: &'a AppConfig, name: &str) -> Option<&'a VaultEntry> {
    config
        .vaults
        .iter()
        .find(|v| v.name.eq_ignore_ascii_case(name.trim()))
}

/// Resolve the currently active vault (`state.active_vault` → `config.default_vault` → first vault).
pub fn resolve_active_vault<'a>(config: &'a AppConfig, state: &AppState) -> Option<&'a VaultEntry> {
    if let Some(active) = state.active_vault.as_deref()
        && let Some(v) = find_vault_by_name(config, active)
    {
        return Some(v);
    }
    if let Some(default) = config.default_vault.as_deref()
        && let Some(v) = find_vault_by_name(config, default)
    {
        return Some(v);
    }
    config.vaults.first()
}

/// Find which registered vault contains `path`, if any.
pub fn find_vault_containing_path<'a>(
    config: &'a AppConfig,
    path: &Path,
) -> Option<&'a VaultEntry> {
    let canon_target = fs::canonicalize(path).ok();
    config.vaults.iter().find(|v| {
        if path.starts_with(&v.path) {
            return true;
        }
        if let (Some(ct), Ok(cv)) = (&canon_target, fs::canonicalize(&v.path)) {
            return ct.starts_with(&cv);
        }
        false
    })
}

/// Suggest a unique vault name derived from a directory's basename.
pub fn unique_vault_name_for_path(config: &AppConfig, path: &Path) -> String {
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Vault")
        .to_string();

    if find_vault_by_name(config, &base).is_none() {
        return base;
    }
    for n in 2..=999 {
        let candidate = format!("{base} {n}");
        if find_vault_by_name(config, &candidate).is_none() {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4())
}

/// Resolve a user-supplied relative (or vault-root `/`-prefixed) entry path against
/// `current_dir_rel` into `(parent_rel, leaf_name)`.
///
/// Rejects empty names, hidden segments (`.foo`), traversal (`..`), and backslashes.
pub fn resolve_relative_vault_target(
    current_dir_rel: &str,
    raw_input: &str,
) -> Result<(String, String), VaultError> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(VaultError::InvalidName(raw_input.to_string()));
    }

    let (base_dir, rel_body) = if let Some(stripped) = trimmed.strip_prefix('/') {
        (String::new(), stripped.trim_end_matches('/'))
    } else {
        (
            normalize_rel_path(current_dir_rel)?,
            trimmed.trim_end_matches('/'),
        )
    };

    if rel_body.is_empty() {
        return Err(VaultError::InvalidName(raw_input.to_string()));
    }

    let mut segments: Vec<String> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').map(str::to_string).collect()
    };

    for seg in rel_body.split('/') {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return Err(VaultError::InvalidName(raw_input.to_string()));
        }
        segments.push(seg.to_string());
    }

    let leaf = segments
        .pop()
        .ok_or_else(|| VaultError::InvalidName(raw_input.to_string()))?;
    let parent_rel = segments.join("/");
    Ok((parent_rel, leaf))
}

fn validate_entry_name(raw: &str) -> Result<String, VaultError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(VaultError::InvalidName(raw.to_string()));
    }
    Ok(trimmed.to_string())
}

/// Returns `true` when `candidate` equals `ancestor` or lies beneath `ancestor/` (ASCII case-insensitive).
fn is_same_or_descendant_ci(ancestor: &str, candidate: &str) -> bool {
    if candidate.eq_ignore_ascii_case(ancestor) {
        return true;
    }
    candidate.len() > ancestor.len()
        && candidate.as_bytes()[ancestor.len()] == b'/'
        && candidate[..ancestor.len()].eq_ignore_ascii_case(ancestor)
}

/// Whether `src_rel` may be moved into the folder `dest_dir_rel` (`""` for the vault root).
///
/// Returns `false` for a folder dropped onto itself or any descendant, and for moves that would
/// leave the entry where it already is (no-op drops). Both arguments are vault-relative POSIX paths.
pub fn is_valid_move_destination(src_rel: &str, dest_dir_rel: &str) -> bool {
    let src = src_rel.trim_matches('/');
    let dest = dest_dir_rel.trim_matches('/');
    if src.is_empty() {
        return false;
    }
    if is_same_or_descendant_ci(src, dest) {
        return false;
    }
    !VaultTree::parent_rel(src).eq_ignore_ascii_case(dest)
}

/// If `key` is `old_rel` or lies beneath it, return the same path rebased onto `new_rel`.
fn remap_rel_path(key: &str, old_rel: &str, new_rel: &str) -> Option<String> {
    if key == old_rel {
        return Some(new_rel.to_string());
    }
    let suffix = key.strip_prefix(old_rel)?.strip_prefix('/')?;
    Some(format!("{new_rel}/{suffix}"))
}

/// Rename `from` to `to` on disk. Case-only renames go through a temporary name because macOS
/// APFS is case-insensitive by default and a direct rename would be a no-op.
fn rename_on_disk(from: &Path, to: &Path, case_only: bool) -> Result<(), VaultError> {
    if !case_only {
        fs::rename(from, to)?;
        return Ok(());
    }
    let tmp_name = format!(".ccw-rename-{}", uuid::Uuid::new_v4());
    let tmp_abs = from.with_file_name(tmp_name);
    fs::rename(from, &tmp_abs)?;
    if let Err(err) = fs::rename(&tmp_abs, to) {
        let _ = fs::rename(&tmp_abs, from);
        return Err(err.into());
    }
    Ok(())
}

fn normalize_rel_path(rel_path: &str) -> Result<String, VaultError> {
    let trimmed = rel_path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return Err(VaultError::PathEscapesVault(rel_path.to_string()));
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

fn path_to_posix_string(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_str()?.to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}
