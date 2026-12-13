//! Shared application-wide Vault store (`Entity<VaultStore>` stored as a GPUI Global).
//!
//! Owns the cached [`VaultTree`], manages the live macOS FSEvents [`VaultWatcher`],
//! performs safe CRUD with `<doc-key>` migration, and broadcasts changes to all open windows.

use crate::ui::{AppConfigGlobal, AppPathsGlobal, AppStateGlobal};
use ccw_core::config::{LibrarySortOrder, VaultEntry};
use ccw_core::vault::{
    Vault, VaultError, VaultTree, VaultWatchEvent, VaultWatcher, create_vault, find_vault_by_name,
    register_vault, remove_vault, resolve_active_vault, set_default_vault,
    unique_vault_name_for_path,
};
use gpui::{Context, Entity, EventEmitter, Global, Task};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Global wrapper giving every window access to the single shared [`VaultStore`].
pub struct AppVaultStore(pub Entity<VaultStore>);
impl Global for AppVaultStore {}

/// Events broadcast by [`VaultStore`] to all open editor windows.
#[derive(Debug, Clone)]
pub enum VaultStoreEvent {
    TreeUpdated,
    VaultSwitched,
    FileModified(PathBuf),
    FileRemoved(PathBuf),
    EntryMoved {
        old_path: PathBuf,
        new_path: PathBuf,
    },
}

pub struct VaultStore {
    active_vault: Option<VaultEntry>,
    tree: VaultTree,
    last_opened: BTreeMap<String, u64>,
    watcher: Option<VaultWatcher>,
    watch_task: Option<Task<()>>,
}

impl EventEmitter<VaultStoreEvent> for VaultStore {}

impl VaultStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let active_vault = {
            let config = &cx.global::<AppConfigGlobal>().0;
            let state = &cx.global::<AppStateGlobal>().0;
            resolve_active_vault(config, state).cloned()
        };

        let mut store = Self {
            active_vault: None,
            tree: VaultTree::default(),
            last_opened: BTreeMap::new(),
            watcher: None,
            watch_task: None,
        };

        if let Some(entry) = active_vault {
            store.activate_vault_internal(entry, cx);
        }

        store
    }

    pub fn active_vault(&self) -> Option<&VaultEntry> {
        self.active_vault.as_ref()
    }

    pub fn vault(&self) -> Option<Vault> {
        self.active_vault.as_ref().map(|v| Vault::new(&v.path))
    }

    pub fn tree(&self) -> &VaultTree {
        &self.tree
    }

    /// Sort order currently configured for the Library tree.
    fn library_sort_order(cx: &Context<Self>) -> LibrarySortOrder {
        cx.global::<AppConfigGlobal>().0.library.sort_order
    }

    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        if let Some(vault) = self.vault()
            && let Ok(mut tree) = VaultTree::scan(vault.root())
        {
            self.last_opened = vault
                .load_metadata()
                .map(|m| m.last_opened)
                .unwrap_or_default();
            tree.sort(Self::library_sort_order(cx), &self.last_opened);
            self.tree = tree;
            cx.emit(VaultStoreEvent::TreeUpdated);
            cx.notify();
        }
    }

    /// Record that a vault-relative note or folder was just opened, persist to `vault.toml`,
    /// and re-sort the in-memory tree immediately when recency sorting is active.
    pub fn record_opened_rel(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        if rel_path.is_empty() {
            return;
        }
        let Some(vault) = self.vault() else {
            return;
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let max_existing = self.last_opened.values().copied().max().unwrap_or(0);
        let ts = now_ms.max(max_existing.saturating_add(1));

        self.last_opened.insert(rel_path.to_string(), ts);
        let _ = vault.record_last_opened(rel_path, ts);
        let order = Self::library_sort_order(cx);
        if order == LibrarySortOrder::RecentlyOpened {
            self.tree.sort(order, &self.last_opened);
            cx.emit(VaultStoreEvent::TreeUpdated);
            cx.notify();
        }
    }

    /// Re-sort the in-memory Library tree using the currently configured sort order.
    /// Call after the Library sort setting changes so every window updates immediately.
    pub fn resort(&mut self, cx: &mut Context<Self>) {
        self.tree
            .sort(Self::library_sort_order(cx), &self.last_opened);
        cx.emit(VaultStoreEvent::TreeUpdated);
        cx.notify();
    }

    /// Record that an absolute path inside the active vault was just opened.
    pub fn record_opened_path(&mut self, abs_path: &Path, cx: &mut Context<Self>) {
        let Some(rel) = self.vault().and_then(|v| v.rel_path_of(abs_path)) else {
            return;
        };
        self.record_opened_rel(&rel, cx);
    }

    /// Switch the active vault by registered name (case-insensitive) and persist `state.toml`.
    pub fn switch_vault_by_name(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<VaultEntry, VaultError> {
        let entry = {
            let config = &cx.global::<AppConfigGlobal>().0;
            find_vault_by_name(config, name)
                .cloned()
                .ok_or_else(|| VaultError::VaultNotFound(name.to_string()))?
        };

        cx.global_mut::<AppStateGlobal>().0.active_vault = Some(entry.name.clone());
        let state = cx.global::<AppStateGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);

        self.activate_vault_internal(entry.clone(), cx);
        cx.emit(VaultStoreEvent::VaultSwitched);
        cx.emit(VaultStoreEvent::TreeUpdated);
        cx.notify();
        Ok(entry)
    }

    /// Register an existing folder as a vault (or activate it if already registered),
    /// persist `config.toml` + `state.toml`, and switch to it immediately.
    pub fn register_and_activate_folder(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<VaultEntry, VaultError> {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);

        // If this path is already registered, simply switch to it.
        let existing_name = cx
            .global::<AppConfigGlobal>()
            .0
            .vaults
            .iter()
            .find(|v| v.path == canonical)
            .map(|v| v.name.clone());

        if let Some(name) = existing_name {
            return self.switch_vault_by_name(&name, cx);
        }

        let name = {
            let config = &cx.global::<AppConfigGlobal>().0;
            unique_vault_name_for_path(config, &canonical)
        };

        let entry = {
            let config = &mut cx.global_mut::<AppConfigGlobal>().0;
            register_vault(config, name, canonical)?
        };
        let config_snapshot = cx.global::<AppConfigGlobal>().0.clone();
        let _ = cx
            .global::<AppPathsGlobal>()
            .0
            .save_config(&config_snapshot);

        cx.global_mut::<AppStateGlobal>().0.active_vault = Some(entry.name.clone());
        let state_snapshot = cx.global::<AppStateGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_state(&state_snapshot);

        self.activate_vault_internal(entry.clone(), cx);
        cx.emit(VaultStoreEvent::VaultSwitched);
        cx.emit(VaultStoreEvent::TreeUpdated);
        cx.notify();
        Ok(entry)
    }

    /// Create a brand-new vault directory (with `.ccwriter/` metadata folder) on disk,
    /// register it in `config.toml`, persist `state.toml`, and switch to it immediately.
    pub fn create_and_activate_vault(
        &mut self,
        name: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<VaultEntry, VaultError> {
        let entry = {
            let config = &mut cx.global_mut::<AppConfigGlobal>().0;
            create_vault(config, name, path)?
        };
        let config_snapshot = cx.global::<AppConfigGlobal>().0.clone();
        let _ = cx
            .global::<AppPathsGlobal>()
            .0
            .save_config(&config_snapshot);

        cx.global_mut::<AppStateGlobal>().0.active_vault = Some(entry.name.clone());
        let state_snapshot = cx.global::<AppStateGlobal>().0.clone();
        let _ = cx.global::<AppPathsGlobal>().0.save_state(&state_snapshot);

        self.activate_vault_internal(entry.clone(), cx);
        cx.emit(VaultStoreEvent::VaultSwitched);
        cx.emit(VaultStoreEvent::TreeUpdated);
        cx.notify();
        Ok(entry)
    }

    /// Remove a vault from CC Writer's registry without deleting any files on disk.
    /// If the removed vault was active, smoothly switches to the next resolved vault (or none).
    pub fn remove_vault_by_name(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), VaultError> {
        let was_active = self
            .active_vault
            .as_ref()
            .is_some_and(|v| v.name.eq_ignore_ascii_case(name));

        let (config_snapshot, state_snapshot, next_active) = {
            let mut config = cx.global::<AppConfigGlobal>().0.clone();
            let mut state = cx.global::<AppStateGlobal>().0.clone();
            remove_vault(&mut config, &mut state, name)?;
            let next = resolve_active_vault(&config, &state).cloned();
            cx.global_mut::<AppConfigGlobal>().0 = config.clone();
            cx.global_mut::<AppStateGlobal>().0 = state.clone();
            (config, state, next)
        };

        let _ = cx
            .global::<AppPathsGlobal>()
            .0
            .save_config(&config_snapshot);
        let _ = cx.global::<AppPathsGlobal>().0.save_state(&state_snapshot);

        if was_active {
            if let Some(entry) = next_active {
                self.activate_vault_internal(entry, cx);
            } else {
                self.watcher = None;
                self.watch_task = None;
                self.active_vault = None;
                self.tree = VaultTree::default();
                self.last_opened.clear();
            }
            cx.emit(VaultStoreEvent::VaultSwitched);
            cx.emit(VaultStoreEvent::TreeUpdated);
        }
        cx.notify();
        Ok(())
    }

    /// Mark a registered vault as the default vault in `config.toml`.
    pub fn set_default_vault_by_name(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), VaultError> {
        {
            let config = &mut cx.global_mut::<AppConfigGlobal>().0;
            set_default_vault(config, name)?;
        }
        let config_snapshot = cx.global::<AppConfigGlobal>().0.clone();
        let _ = cx
            .global::<AppPathsGlobal>()
            .0
            .save_config(&config_snapshot);
        cx.notify();
        Ok(())
    }

    /// Create a new `.md` note inside the active vault and immediately refresh the tree.
    pub fn create_note(
        &mut self,
        parent_rel: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, VaultError> {
        let vault = self
            .vault()
            .ok_or_else(|| VaultError::VaultNotFound("no active vault".into()))?;
        let created = vault.create_note(parent_rel, name, "")?;
        self.rescan(cx);
        Ok(created)
    }

    /// Create `Onboarding.md` at the root of the active vault if one is active.
    ///
    /// Returns `Ok(None)` when no vault is active (no-op), or `Ok(Some((path, created)))`
    /// where `created` is `false` if `Onboarding.md` already existed.
    pub fn create_onboarding_note(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Option<(PathBuf, bool)>, VaultError> {
        let Some(vault) = self.vault() else {
            return Ok(None);
        };
        let (path, created) = vault.ensure_onboarding_note()?;
        if created {
            self.rescan(cx);
        }
        Ok(Some((path, created)))
    }

    /// Create a new folder inside the active vault and immediately refresh the tree.
    pub fn create_folder(
        &mut self,
        parent_rel: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, VaultError> {
        let vault = self
            .vault()
            .ok_or_else(|| VaultError::VaultNotFound("no active vault".into()))?;
        let created = vault.create_folder(parent_rel, name)?;
        self.rescan(cx);
        Ok(created)
    }

    /// Rename a note or folder in the active vault, migrating `<doc-key>`s and notifying windows.
    pub fn rename_entry(
        &mut self,
        rel_path: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(PathBuf, PathBuf), VaultError> {
        let vault = self
            .vault()
            .ok_or_else(|| VaultError::VaultNotFound("no active vault".into()))?;
        let old_path = vault.root().join(rel_path);
        let new_path = vault.rename_entry(rel_path, new_name)?;
        self.rescan(cx);
        cx.emit(VaultStoreEvent::EntryMoved {
            old_path: old_path.clone(),
            new_path: new_path.clone(),
        });
        Ok((old_path, new_path))
    }

    /// Move a note or folder into `dest_folder_rel` (`""` for root), migrating `<doc-key>`s.
    pub fn move_entry(
        &mut self,
        src_rel: &str,
        dest_folder_rel: &str,
        cx: &mut Context<Self>,
    ) -> Result<(PathBuf, PathBuf), VaultError> {
        let vault = self
            .vault()
            .ok_or_else(|| VaultError::VaultNotFound("no active vault".into()))?;
        let old_path = vault.root().join(src_rel);
        let new_path = vault.move_entry(src_rel, dest_folder_rel)?;
        self.rescan(cx);
        cx.emit(VaultStoreEvent::EntryMoved {
            old_path: old_path.clone(),
            new_path: new_path.clone(),
        });
        Ok((old_path, new_path))
    }

    /// Safely move a note or folder to macOS Trash and refresh the tree.
    pub fn delete_to_trash(
        &mut self,
        rel_path: &str,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, VaultError> {
        let vault = self
            .vault()
            .ok_or_else(|| VaultError::VaultNotFound("no active vault".into()))?;
        let old_path = vault.root().join(rel_path);
        vault.delete_to_trash(rel_path)?;
        self.rescan(cx);
        cx.emit(VaultStoreEvent::FileRemoved(old_path.clone()));
        Ok(old_path)
    }

    fn activate_vault_internal(&mut self, entry: VaultEntry, cx: &mut Context<Self>) {
        self.watcher = None;
        self.watch_task = None;

        let vault = Vault::new(&entry.path);
        self.last_opened = vault
            .load_metadata()
            .map(|m| m.last_opened)
            .unwrap_or_default();
        let mut tree = VaultTree::scan(vault.root()).unwrap_or_default();
        tree.sort(Self::library_sort_order(cx), &self.last_opened);
        self.tree = tree;

        if let Ok((watcher, rx)) = VaultWatcher::start(&entry.path) {
            self.watcher = Some(watcher);
            self.watch_task = Some(cx.spawn(async move |this, cx| {
                while let Some(first_ev) = rx.recv().await {
                    // Coalesce rapid FSEvents bursts (e.g. git checkout or Finder bulk ops)
                    // with a single-shot 60ms delay (zero idle polling).
                    cx.background_executor()
                        .timer(Duration::from_millis(60))
                        .await;

                    let mut events = vec![first_ev];
                    events.extend(rx.drain_pending());

                    let mut tree_changed = false;
                    let mut modified = BTreeSet::new();
                    let mut removed = BTreeSet::new();

                    for ev in events {
                        match ev {
                            VaultWatchEvent::TreeChanged => tree_changed = true,
                            VaultWatchEvent::FileModified(p) => {
                                removed.remove(&p);
                                modified.insert(p);
                            }
                            VaultWatchEvent::FileRemoved(p) => {
                                modified.remove(&p);
                                removed.insert(p);
                            }
                        }
                    }

                    let updated = this.update(cx, |store, cx| {
                        if tree_changed {
                            store.rescan(cx);
                        }
                        for path in modified {
                            cx.emit(VaultStoreEvent::FileModified(path));
                        }
                        for path in removed {
                            cx.emit(VaultStoreEvent::FileRemoved(path));
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            }));
        }

        self.active_vault = Some(entry);
    }
}
