//! Recursive `.md` directory tree indexer for a CC Writer vault.
//!
//! Hidden files and dot-folders (including `.ccwriter/`, `.git/`, `.DS_Store`)
//! are never indexed. Markdown notes and image assets (see [`is_image_file_name`]) are
//! listed inside folders; only notes enter the flat note index. Folders sort before
//! files, case-insensitively.

use crate::config::LibrarySortOrder;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Whether a tree node is a folder or a Markdown note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultNodeKind {
    Folder {
        children: Vec<VaultNode>,
    },
    /// Markdown note (`.md`), editable in the text editor.
    Note,
    /// Image asset (see [`is_image_file_name`]); listed in the tree but never opened as text.
    Asset,
}

/// A single folder or `.md` note inside a vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultNode {
    /// Entry file or folder name (e.g. `"chapters"` or `"intro.md"`).
    pub name: String,
    /// Normalized forward-slash path relative to the vault root (e.g. `"chapters/intro.md"`).
    pub rel_path: String,
    /// Absolute filesystem path.
    pub abs_path: PathBuf,
    pub kind: VaultNodeKind,
}

impl VaultNode {
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, VaultNodeKind::Folder { .. })
    }

    pub fn is_note(&self) -> bool {
        matches!(self.kind, VaultNodeKind::Note)
    }

    pub fn is_asset(&self) -> bool {
        matches!(self.kind, VaultNodeKind::Asset)
    }

    /// Display label for the Library UI (strips `.md` extension for notes).
    pub fn display_name(&self) -> &str {
        if self.is_note() {
            strip_md_extension(&self.name)
        } else {
            &self.name
        }
    }

    pub fn children(&self) -> &[VaultNode] {
        match &self.kind {
            VaultNodeKind::Folder { children } => children,
            VaultNodeKind::Note | VaultNodeKind::Asset => &[],
        }
    }
}

/// Flat note entry cached alongside [`VaultTree`] for O(1) Quick-Switcher access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteEntry {
    /// Normalized forward-slash path relative to the vault root.
    pub rel_path: String,
    /// Stem without `.md` extension (e.g. `"intro"`).
    pub display_name: String,
    /// Absolute path on disk.
    pub abs_path: PathBuf,
}

/// A flattened row produced from [`VaultTree::flatten_visible`] for keyboard/Vim navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleTreeRow {
    pub name: String,
    pub display_name: String,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub depth: usize,
    pub is_folder: bool,
    /// `true` for image assets, which are listed but cannot be opened in the text editor.
    pub is_asset: bool,
    pub is_expanded: bool,
    pub has_children: bool,
}

/// Complete scanned tree + flat note index for an active vault.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultTree {
    pub root: PathBuf,
    pub nodes: Vec<VaultNode>,
    pub all_notes: Vec<NoteEntry>,
}

impl VaultTree {
    /// Scan a vault directory recursively, ignoring dot-files/dot-folders and symlink loops.
    pub fn scan(root: impl AsRef<Path>) -> std::io::Result<Self> {
        let root_path = root.as_ref().to_path_buf();
        let canonical_root = fs::canonicalize(&root_path).unwrap_or_else(|_| root_path.clone());
        let mut visited_dirs = HashSet::new();
        visited_dirs.insert(canonical_root);

        let mut all_notes = Vec::new();
        let nodes = scan_dir(&root_path, "", &mut visited_dirs, &mut all_notes)?;
        all_notes.sort_by(|a, b| {
            a.rel_path
                .to_ascii_lowercase()
                .cmp(&b.rel_path.to_ascii_lowercase())
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });

        Ok(Self {
            root: root_path,
            nodes,
            all_notes,
        })
    }

    /// Flatten visible rows according to which folder `rel_path`s are currently expanded.
    pub fn flatten_visible(&self, expanded_dirs: &HashSet<String>) -> Vec<VisibleTreeRow> {
        let mut out = Vec::new();
        flatten_nodes(&self.nodes, 0, expanded_dirs, &mut out);
        out
    }

    /// Re-sort folders, subfolders, and notes at every level using `order`.
    ///
    /// [`LibrarySortOrder::RecentlyOpened`] uses `last_opened` recency (most recent first),
    /// where a folder's effective recency is the maximum of its own timestamp and that of
    /// any descendant. The alphabetical orders compare display names case-insensitively.
    /// Folders always sort before sibling notes at the same directory level.
    pub fn sort(&mut self, order: LibrarySortOrder, last_opened: &BTreeMap<String, u64>) {
        sort_nodes(&mut self.nodes, order, last_opened);
    }

    /// Return the normalized parent folder relative path (`""` for top-level entries).
    pub fn parent_rel(rel_path: &str) -> String {
        match rel_path.rsplit_once('/') {
            Some((parent, _)) => parent.to_string(),
            None => String::new(),
        }
    }

    /// Collect all ancestor folder relative paths for a given entry so expanding them reveals it.
    pub fn ancestor_dirs(rel_path: &str) -> Vec<String> {
        let mut ancestors = Vec::new();
        let mut current = Self::parent_rel(rel_path);
        while !current.is_empty() {
            ancestors.push(current.clone());
            current = Self::parent_rel(&current);
        }
        ancestors
    }
}

fn flatten_nodes(
    nodes: &[VaultNode],
    depth: usize,
    expanded_dirs: &HashSet<String>,
    out: &mut Vec<VisibleTreeRow>,
) {
    for node in nodes {
        match &node.kind {
            VaultNodeKind::Folder { children } => {
                let is_expanded = expanded_dirs.contains(&node.rel_path);
                out.push(VisibleTreeRow {
                    name: node.name.clone(),
                    display_name: node.name.clone(),
                    rel_path: node.rel_path.clone(),
                    abs_path: node.abs_path.clone(),
                    depth,
                    is_folder: true,
                    is_asset: false,
                    is_expanded,
                    has_children: !children.is_empty(),
                });
                if is_expanded {
                    flatten_nodes(children, depth + 1, expanded_dirs, out);
                }
            }
            VaultNodeKind::Note | VaultNodeKind::Asset => {
                out.push(VisibleTreeRow {
                    name: node.name.clone(),
                    display_name: node.display_name().to_string(),
                    rel_path: node.rel_path.clone(),
                    abs_path: node.abs_path.clone(),
                    depth,
                    is_folder: false,
                    is_asset: node.is_asset(),
                    is_expanded: false,
                    has_children: false,
                });
            }
        }
    }
}

fn scan_dir(
    dir: &Path,
    rel_prefix: &str,
    visited_dirs: &mut HashSet<PathBuf>,
    all_notes: &mut Vec<NoteEntry>,
) -> std::io::Result<Vec<VaultNode>> {
    let mut nodes = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(nodes),
        Err(err) => return Err(err),
    };

    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let file_name_os = entry.file_name();
        let Some(name) = file_name_os.to_str() else {
            continue;
        };

        // Never index hidden files or dot-folders (`.ccwriter/`, `.git/`, `.DS_Store`, etc.).
        if name.starts_with('.') {
            continue;
        }

        let abs_path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        let rel_path = if rel_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{rel_prefix}/{name}")
        };

        // Follow symlinks carefully only if they don't form a cycle.
        let is_dir = if file_type.is_dir() {
            true
        } else if file_type.is_symlink() {
            fs::metadata(&abs_path).is_ok_and(|m| m.is_dir())
        } else {
            false
        };

        if is_dir {
            let Ok(canonical) = fs::canonicalize(&abs_path) else {
                continue;
            };
            if !visited_dirs.insert(canonical.clone()) {
                continue;
            }
            let children = scan_dir(&abs_path, &rel_path, visited_dirs, all_notes)?;
            visited_dirs.remove(&canonical);
            nodes.push(VaultNode {
                name: name.to_string(),
                rel_path,
                abs_path,
                kind: VaultNodeKind::Folder { children },
            });
        } else {
            let is_file = file_type.is_file()
                || (file_type.is_symlink() && fs::metadata(&abs_path).is_ok_and(|m| m.is_file()));
            if is_file && is_markdown_file_name(name) {
                let display_name = strip_md_extension(name).to_string();
                all_notes.push(NoteEntry {
                    rel_path: rel_path.clone(),
                    display_name,
                    abs_path: abs_path.clone(),
                });
                nodes.push(VaultNode {
                    name: name.to_string(),
                    rel_path,
                    abs_path,
                    kind: VaultNodeKind::Note,
                });
            } else if is_file && is_image_file_name(name) {
                nodes.push(VaultNode {
                    name: name.to_string(),
                    rel_path,
                    abs_path,
                    kind: VaultNodeKind::Asset,
                });
            }
        }
    }

    // Folders first, then notes; case-insensitive alphabetical with exact tie-break.
    nodes.sort_by(|a, b| {
        b.is_folder()
            .cmp(&a.is_folder())
            .then_with(|| alphabetical_cmp(a, b))
    });

    Ok(nodes)
}

/// Case-insensitive ascending comparison by display name (`.md` stripped), with exact tie-break.
fn alphabetical_cmp(a: &VaultNode, b: &VaultNode) -> Ordering {
    a.display_name()
        .bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(
            b.display_name()
                .bytes()
                .map(|byte| byte.to_ascii_lowercase()),
        )
        .then_with(|| a.name.cmp(&b.name))
}

fn sort_nodes_alphabetical(nodes: &mut [VaultNode], descending: bool) {
    for node in nodes.iter_mut() {
        if let VaultNodeKind::Folder { children } = &mut node.kind {
            sort_nodes_alphabetical(children, descending);
        }
    }
    nodes.sort_by(|a, b| {
        b.is_folder().cmp(&a.is_folder()).then_with(|| {
            if descending {
                alphabetical_cmp(b, a)
            } else {
                alphabetical_cmp(a, b)
            }
        })
    });
}

fn sort_nodes(
    nodes: &mut [VaultNode],
    order: LibrarySortOrder,
    last_opened: &BTreeMap<String, u64>,
) {
    match order {
        LibrarySortOrder::Alphabetical => sort_nodes_alphabetical(nodes, false),
        LibrarySortOrder::AlphabeticalDescending => sort_nodes_alphabetical(nodes, true),
        LibrarySortOrder::RecentlyOpened => {
            sort_nodes_by_recency(nodes, last_opened);
        }
    }
}

fn sort_nodes_by_recency(
    nodes: &mut [VaultNode],
    last_opened: &BTreeMap<String, u64>,
) -> Option<u64> {
    let mut recencies: Vec<Option<u64>> = Vec::with_capacity(nodes.len());
    let mut max_recency: Option<u64> = None;

    for node in nodes.iter_mut() {
        let own = last_opened.get(&node.rel_path).copied();
        let effective = match &mut node.kind {
            VaultNodeKind::Folder { children } => {
                let child_max = sort_nodes_by_recency(children, last_opened);
                match (own, child_max) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
            VaultNodeKind::Note | VaultNodeKind::Asset => own,
        };
        if let Some(ts) = effective {
            max_recency = Some(max_recency.map_or(ts, |cur| cur.max(ts)));
        }
        recencies.push(effective);
    }

    // Build an index permutation using the precomputed effective recencies.
    let mut perm: Vec<usize> = (0..nodes.len()).collect();
    perm.sort_by(|&ia, &ib| {
        let a = &nodes[ia];
        let b = &nodes[ib];
        b.is_folder()
            .cmp(&a.is_folder())
            .then_with(|| recencies[ib].cmp(&recencies[ia]))
            .then_with(|| alphabetical_cmp(a, b))
    });

    // Apply permutation in-place.
    let mut moved = vec![false; nodes.len()];
    for i in 0..nodes.len() {
        if moved[i] || perm[i] == i {
            continue;
        }
        let mut cur = i;
        loop {
            let next = perm[cur];
            moved[cur] = true;
            if next == i {
                break;
            }
            nodes.swap(cur, next);
            cur = next;
        }
    }

    max_recency
}

/// Returns true if the filename has a `.md` extension (case-insensitive).
pub fn is_markdown_file_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// Image extensions indexed as Library assets (case-insensitive).
pub const IMAGE_ASSET_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "tif", "tiff", "avif",
];

/// Returns true if the filename has an image asset extension (case-insensitive).
pub fn is_image_file_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            IMAGE_ASSET_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

/// Strip a trailing `.md` (case-insensitive) extension for display.
pub fn strip_md_extension(name: &str) -> &str {
    if name.len() >= 3 && name[name.len() - 3..].eq_ignore_ascii_case(".md") {
        &name[..name.len() - 3]
    } else {
        name
    }
}
