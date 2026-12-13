//! Left Pane — Library: multi-vault switcher (`Ctrl+1`-`9`), collapsible `.md`
//! folder/note tree (`1`-`9` for notes, `Shift+1`-`9` for folders), inline create/rename/move/trash
//! actions, and full Vim navigation (`j/k/h/l/gg/G/Enter/o/a/A/r/m/d/Esc`).

use super::{ctrl_digit_index, shift_digit_index, unshifted_digit_index};
use crate::ui::{
    AppConfigGlobal, AppStateGlobal, AppTheme, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3,
    SPACE_4, sharp_div, theme_color,
};
use crate::vault_store::{AppVaultStore, VaultStoreEvent};
use ccw_core::vault::{
    VaultTree, VisibleTreeRow, clamp_pane_width, is_valid_move_destination, strip_md_extension,
};
use ccw_core::vim::StatusMessage;
use gpui::{
    ClickEvent, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point, ScrollHandle, SharedString,
    Styled, Window, div, prelude::*, px,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Events emitted by [`LibraryPane`] to its parent [`crate::editor::EditorView`].
#[derive(Debug, Clone)]
pub enum LibraryEvent {
    OpenNote { path: PathBuf, new_window: bool },
    ReturnFocusToEditor,
    InteractionLockChanged(bool),
    StatusNotice(StatusMessage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InlinePrompt {
    NewNote {
        parent_rel: String,
        input: String,
    },
    NewFolder {
        parent_rel: String,
        input: String,
    },
    Rename {
        rel_path: String,
        is_folder: bool,
        input: String,
    },
    Move {
        rel_path: String,
        input: String,
    },
    ConfirmDelete {
        rel_path: String,
        display_name: String,
    },
}

const CONTEXT_MENU_WIDTH_PX: f32 = 196.0;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContextMenuAction {
    NewNote {
        parent_rel: String,
    },
    NewFolder {
        parent_rel: String,
    },
    Rename {
        rel_path: String,
        is_folder: bool,
        initial_name: String,
    },
    Move {
        rel_path: String,
        current_parent: String,
    },
    Trash {
        rel_path: String,
        display_name: String,
    },
}

#[derive(Debug, Clone)]
struct ContextMenuItem {
    label: &'static str,
    shortcut: &'static str,
    is_destructive: bool,
    separator_before: bool,
    action: ContextMenuAction,
}

#[derive(Debug, Clone)]
struct ContextMenuState {
    position: Point<Pixels>,
    items: Vec<ContextMenuItem>,
    selected_index: usize,
}

/// Payload carried while dragging a Library entry (note, image asset, or folder).
#[derive(Debug, Clone)]
struct LibraryDrag {
    rel_path: String,
    name: String,
}

/// Floating label drawn under the pointer while a Library entry is being dragged.
struct LibraryDragPreview {
    label: SharedString,
}

impl Render for LibraryDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        sharp_div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .bg(theme_color(theme.surfaces.modal))
            .border_1()
            .border_color(theme_color(theme.borders.focused))
            .text_size(px(12.0))
            .text_color(theme_color(theme.text.primary))
            .child(self.label.clone())
    }
}

pub struct LibraryPane {
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    expanded_dirs: HashSet<String>,
    selected_index: usize,
    active_file_path: Option<PathBuf>,
    vault_dropdown_open: bool,
    vault_dropdown_index: usize,
    inline_prompt: Option<InlinePrompt>,
    context_menu: Option<ContextMenuState>,
    pending_g: bool,
}

impl EventEmitter<LibraryEvent> for LibraryPane {}

impl LibraryPane {
    pub fn new(active_file_path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let scroll_handle = ScrollHandle::new();

        // Keep Library in sync with shared VaultStore tree & vault switches.
        let store = cx.global::<AppVaultStore>().0.clone();
        cx.subscribe(&store, |this, _store, event, cx| match event {
            VaultStoreEvent::VaultSwitched => {
                this.expanded_dirs.clear();
                this.selected_index = 0;
                this.vault_dropdown_open = false;
                this.context_menu = None;
                this.set_inline_prompt(None, cx);
                this.expand_to_active_file(cx);
                cx.notify();
            }
            VaultStoreEvent::TreeUpdated
            | VaultStoreEvent::EntryMoved { .. }
            | VaultStoreEvent::FileRemoved(_) => {
                this.clamp_selection(cx);
                cx.notify();
            }
            VaultStoreEvent::FileModified(_) => {}
        })
        .detach();

        let mut pane = Self {
            focus_handle,
            scroll_handle,
            expanded_dirs: HashSet::new(),
            selected_index: 0,
            active_file_path,
            vault_dropdown_open: false,
            vault_dropdown_index: 0,
            inline_prompt: None,
            context_menu: None,
            pending_g: false,
        };
        pane.expand_to_active_file(cx);
        pane
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// Returns `true` while the pane holds an interaction lock (open vault dropdown or inline prompt).
    pub fn interaction_locked(&self) -> bool {
        self.vault_dropdown_open || self.inline_prompt.is_some()
    }

    /// Returns `true` when an inline text input prompt (New Note/Folder, Rename, Move) is active.
    pub fn has_active_text_input(&self) -> bool {
        matches!(
            self.inline_prompt,
            Some(
                InlinePrompt::NewNote { .. }
                    | InlinePrompt::NewFolder { .. }
                    | InlinePrompt::Rename { .. }
                    | InlinePrompt::Move { .. }
            )
        )
    }

    pub fn clear_pending_keys(&mut self) {
        self.pending_g = false;
    }

    pub fn set_active_file_path(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.active_file_path = path;
        self.expand_to_active_file(cx);
        cx.notify();
    }

    /// Reveal and select the currently active document inside the tree if it belongs to the active vault.
    pub fn expand_to_active_file(&mut self, cx: &Context<Self>) {
        let Some(active) = &self.active_file_path else {
            return;
        };
        let store = cx.global::<AppVaultStore>().0.read(cx);
        let Some(vault) = store.vault() else {
            return;
        };
        if let Some(rel) = vault.rel_path_of(active) {
            for anc in VaultTree::ancestor_dirs(&rel) {
                self.expanded_dirs.insert(anc);
            }
            let rows = store.tree().flatten_visible(&self.expanded_dirs);
            if let Some(idx) = rows.iter().position(|r| r.rel_path == rel) {
                self.selected_index = idx;
                self.scroll_handle.scroll_to_item(idx);
            }
        }
    }

    fn visible_rows(&self, cx: &gpui::App) -> Vec<VisibleTreeRow> {
        let store = cx.global::<AppVaultStore>().0.read(cx);
        store.tree().flatten_visible(&self.expanded_dirs)
    }

    fn clamp_selection(&mut self, cx: &Context<Self>) {
        let count = self.visible_rows(cx).len();
        if count == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= count {
            self.selected_index = count - 1;
        }
    }

    fn update_interaction_lock(&self, cx: &mut Context<Self>) {
        cx.emit(LibraryEvent::InteractionLockChanged(
            self.interaction_locked(),
        ));
    }

    fn set_context_menu(&mut self, menu: Option<ContextMenuState>, cx: &mut Context<Self>) {
        self.context_menu = menu;
        self.pending_g = false;
        self.update_interaction_lock(cx);
        cx.notify();
    }

    /// Close the right-click context menu (e.g. when the left pane hides).
    pub fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.set_context_menu(None, cx);
        }
    }

    fn set_dropdown_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.vault_dropdown_open = open;
        if open {
            self.context_menu = None;
            let active_name = cx
                .global::<AppVaultStore>()
                .0
                .read(cx)
                .active_vault()
                .map(|v| v.name.clone());
            let vaults = &cx.global::<AppConfigGlobal>().0.vaults;
            self.vault_dropdown_index = active_name
                .as_deref()
                .and_then(|name| {
                    vaults
                        .iter()
                        .position(|v| v.name.eq_ignore_ascii_case(name))
                })
                .unwrap_or(0);
        }
        self.update_interaction_lock(cx);
        cx.notify();
    }

    fn set_inline_prompt(&mut self, prompt: Option<InlinePrompt>, cx: &mut Context<Self>) {
        self.inline_prompt = prompt;
        if self.inline_prompt.is_some() {
            self.context_menu = None;
        }
        self.pending_g = false;
        self.update_interaction_lock(cx);
        cx.notify();
    }

    pub fn target_parent_rel(&self, cx: &gpui::App) -> String {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(self.selected_index) else {
            return String::new();
        };
        if row.is_folder {
            row.rel_path.clone()
        } else {
            VaultTree::parent_rel(&row.rel_path)
        }
    }

    /// Expand ancestors (and the entry itself if it's a folder) and select `rel_path` in the tree.
    pub fn expand_and_select_rel(
        &mut self,
        rel_path: &str,
        is_folder: bool,
        cx: &mut Context<Self>,
    ) {
        for anc in VaultTree::ancestor_dirs(rel_path) {
            self.expanded_dirs.insert(anc);
        }
        if is_folder && !rel_path.is_empty() {
            self.expanded_dirs.insert(rel_path.to_string());
        }
        let rows = self.visible_rows(cx);
        if let Some(idx) = rows.iter().position(|r| r.rel_path == rel_path) {
            self.selected_index = idx;
            self.scroll_handle.scroll_to_item(idx);
        }
        cx.notify();
    }

    pub fn prompt_new_note_in(
        &mut self,
        parent_rel: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .is_none()
        {
            cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(
                "Add or select a vault first",
            )));
            return;
        }
        self.vault_dropdown_open = false;
        self.focus_handle.focus(window);
        self.set_inline_prompt(
            Some(InlinePrompt::NewNote {
                parent_rel,
                input: String::new(),
            }),
            cx,
        );
    }

    pub fn prompt_new_folder_in(
        &mut self,
        parent_rel: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .is_none()
        {
            cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(
                "Add or select a vault first",
            )));
            return;
        }
        self.vault_dropdown_open = false;
        self.focus_handle.focus(window);
        self.set_inline_prompt(
            Some(InlinePrompt::NewFolder {
                parent_rel,
                input: String::new(),
            }),
            cx,
        );
    }

    pub fn prompt_rename_rel(
        &mut self,
        rel_path: String,
        is_folder: bool,
        initial_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vault_dropdown_open = false;
        self.focus_handle.focus(window);
        self.set_inline_prompt(
            Some(InlinePrompt::Rename {
                rel_path,
                is_folder,
                input: initial_name,
            }),
            cx,
        );
    }

    fn start_new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent_rel = self.target_parent_rel(cx);
        self.prompt_new_note_in(parent_rel, window, cx);
    }

    fn start_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent_rel = self.target_parent_rel(cx);
        self.prompt_new_folder_in(parent_rel, window, cx);
    }

    fn start_rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(self.selected_index) else {
            return;
        };
        let initial = if row.is_folder || row.is_asset {
            row.name.clone()
        } else {
            strip_md_extension(&row.name).to_string()
        };
        self.prompt_rename_rel(row.rel_path.clone(), row.is_folder, initial, window, cx);
    }

    fn open_row_context_menu(
        &mut self,
        idx: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(idx) else {
            return;
        };
        self.selected_index = idx;
        self.vault_dropdown_open = false;
        self.inline_prompt = None;
        self.focus_handle.focus(window);

        let parent_rel = if row.is_folder {
            row.rel_path.clone()
        } else {
            VaultTree::parent_rel(&row.rel_path)
        };
        let initial_name = if row.is_folder || row.is_asset {
            row.name.clone()
        } else {
            strip_md_extension(&row.name).to_string()
        };
        let current_parent = VaultTree::parent_rel(&row.rel_path);

        let items = vec![
            ContextMenuItem {
                label: "New Note",
                shortcut: "a",
                is_destructive: false,
                separator_before: false,
                action: ContextMenuAction::NewNote {
                    parent_rel: parent_rel.clone(),
                },
            },
            ContextMenuItem {
                label: "New Folder",
                shortcut: "A",
                is_destructive: false,
                separator_before: false,
                action: ContextMenuAction::NewFolder { parent_rel },
            },
            ContextMenuItem {
                label: "Rename",
                shortcut: "r",
                is_destructive: false,
                separator_before: true,
                action: ContextMenuAction::Rename {
                    rel_path: row.rel_path.clone(),
                    is_folder: row.is_folder,
                    initial_name,
                },
            },
            ContextMenuItem {
                label: "Move",
                shortcut: "m",
                is_destructive: false,
                separator_before: false,
                action: ContextMenuAction::Move {
                    rel_path: row.rel_path.clone(),
                    current_parent,
                },
            },
            ContextMenuItem {
                label: "Move to Trash",
                shortcut: "d",
                is_destructive: true,
                separator_before: true,
                action: ContextMenuAction::Trash {
                    rel_path: row.rel_path.clone(),
                    display_name: row.name.clone(),
                },
            },
        ];

        self.set_context_menu(
            Some(ContextMenuState {
                position,
                items,
                selected_index: 0,
            }),
            cx,
        );
    }

    fn open_root_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .is_none()
        {
            return;
        }
        self.vault_dropdown_open = false;
        self.inline_prompt = None;
        self.focus_handle.focus(window);

        let items = vec![
            ContextMenuItem {
                label: "New Note",
                shortcut: "a",
                is_destructive: false,
                separator_before: false,
                action: ContextMenuAction::NewNote {
                    parent_rel: String::new(),
                },
            },
            ContextMenuItem {
                label: "New Folder",
                shortcut: "A",
                is_destructive: false,
                separator_before: false,
                action: ContextMenuAction::NewFolder {
                    parent_rel: String::new(),
                },
            },
        ];

        self.set_context_menu(
            Some(ContextMenuState {
                position,
                items,
                selected_index: 0,
            }),
            cx,
        );
    }

    fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        match action {
            ContextMenuAction::NewNote { parent_rel } => {
                self.prompt_new_note_in(parent_rel, window, cx);
            }
            ContextMenuAction::NewFolder { parent_rel } => {
                self.prompt_new_folder_in(parent_rel, window, cx);
            }
            ContextMenuAction::Rename {
                rel_path,
                is_folder,
                initial_name,
            } => {
                self.prompt_rename_rel(rel_path, is_folder, initial_name, window, cx);
            }
            ContextMenuAction::Move {
                rel_path,
                current_parent,
            } => {
                self.vault_dropdown_open = false;
                self.focus_handle.focus(window);
                self.set_inline_prompt(
                    Some(InlinePrompt::Move {
                        rel_path,
                        input: current_parent,
                    }),
                    cx,
                );
            }
            ContextMenuAction::Trash {
                rel_path,
                display_name,
            } => {
                self.vault_dropdown_open = false;
                self.focus_handle.focus(window);
                self.set_inline_prompt(
                    Some(InlinePrompt::ConfirmDelete {
                        rel_path,
                        display_name,
                    }),
                    cx,
                );
            }
        }
    }

    fn start_move_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(self.selected_index) else {
            return;
        };
        let current_parent = VaultTree::parent_rel(&row.rel_path);
        self.vault_dropdown_open = false;
        self.focus_handle.focus(window);
        self.set_inline_prompt(
            Some(InlinePrompt::Move {
                rel_path: row.rel_path.clone(),
                input: current_parent,
            }),
            cx,
        );
    }

    fn start_delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(self.selected_index) else {
            return;
        };
        self.vault_dropdown_open = false;
        self.focus_handle.focus(window);
        self.set_inline_prompt(
            Some(InlinePrompt::ConfirmDelete {
                rel_path: row.rel_path.clone(),
                display_name: row.name.clone(),
            }),
            cx,
        );
    }

    fn commit_inline_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.inline_prompt.clone() else {
            return;
        };
        let store = cx.global::<AppVaultStore>().0.clone();

        match prompt {
            InlinePrompt::NewNote { parent_rel, input } => {
                let res = store.update(cx, |s, cx| s.create_note(&parent_rel, &input, cx));
                match res {
                    Ok(created_path) => {
                        if !parent_rel.is_empty() {
                            self.expanded_dirs.insert(parent_rel);
                        }
                        self.set_inline_prompt(None, cx);
                        cx.emit(LibraryEvent::OpenNote {
                            path: created_path,
                            new_window: false,
                        });
                    }
                    Err(err) => {
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                            "Create note failed: {err}"
                        ))));
                    }
                }
            }
            InlinePrompt::NewFolder { parent_rel, input } => {
                let res = store.update(cx, |s, cx| s.create_folder(&parent_rel, &input, cx));
                match res {
                    Ok(created_path) => {
                        if !parent_rel.is_empty() {
                            self.expanded_dirs.insert(parent_rel);
                        }
                        if let Some(rel) = store
                            .read(cx)
                            .vault()
                            .and_then(|v| v.rel_path_of(&created_path))
                        {
                            self.expanded_dirs.insert(rel.clone());
                            let rows = self.visible_rows(cx);
                            if let Some(idx) = rows.iter().position(|r| r.rel_path == rel) {
                                self.selected_index = idx;
                                self.scroll_handle.scroll_to_item(idx);
                            }
                        }
                        self.set_inline_prompt(None, cx);
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(
                            "Folder created",
                        )));
                    }
                    Err(err) => {
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                            "Create folder failed: {err}"
                        ))));
                    }
                }
            }
            InlinePrompt::Rename {
                rel_path,
                is_folder,
                input,
            } => {
                let was_expanded = is_folder && self.expanded_dirs.contains(&rel_path);
                let res = store.update(cx, |s, cx| s.rename_entry(&rel_path, &input, cx));
                match res {
                    Ok((_old_path, new_path)) => {
                        if let Some(new_rel) = store
                            .read(cx)
                            .vault()
                            .and_then(|v| v.rel_path_of(&new_path))
                        {
                            if was_expanded {
                                self.remap_expanded_dirs(&rel_path, &new_rel);
                            }
                            let rows = self.visible_rows(cx);
                            if let Some(idx) = rows.iter().position(|r| r.rel_path == new_rel) {
                                self.selected_index = idx;
                                self.scroll_handle.scroll_to_item(idx);
                            }
                        }
                        self.set_inline_prompt(None, cx);
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info("Renamed")));
                    }
                    Err(err) => {
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                            "Rename failed: {err}"
                        ))));
                    }
                }
            }
            InlinePrompt::Move { rel_path, input } => {
                let dest_dir = input.trim().to_string();
                let res = store.update(cx, |s, cx| s.move_entry(&rel_path, &dest_dir, cx));
                match res {
                    Ok((_old_path, new_path)) => {
                        if !dest_dir.is_empty() {
                            self.expanded_dirs.insert(dest_dir.clone());
                            for anc in VaultTree::ancestor_dirs(&dest_dir) {
                                self.expanded_dirs.insert(anc);
                            }
                        }
                        if let Some(new_rel) = store
                            .read(cx)
                            .vault()
                            .and_then(|v| v.rel_path_of(&new_path))
                        {
                            self.remap_expanded_dirs(&rel_path, &new_rel);
                            let rows = self.visible_rows(cx);
                            if let Some(idx) = rows.iter().position(|r| r.rel_path == new_rel) {
                                self.selected_index = idx;
                                self.scroll_handle.scroll_to_item(idx);
                            }
                        }
                        self.set_inline_prompt(None, cx);
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info("Moved")));
                    }
                    Err(err) => {
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                            "Move failed: {err}"
                        ))));
                    }
                }
            }
            InlinePrompt::ConfirmDelete { rel_path, .. } => {
                let res = store.update(cx, |s, cx| s.delete_to_trash(&rel_path, cx));
                match res {
                    Ok(_) => {
                        self.expanded_dirs.remove(&rel_path);
                        self.set_inline_prompt(None, cx);
                        self.clamp_selection(cx);
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(
                            "Moved to Trash",
                        )));
                    }
                    Err(err) => {
                        self.set_inline_prompt(None, cx);
                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                            "Trash failed: {err}"
                        ))));
                    }
                }
            }
        }
    }

    fn prompt_add_vault_folder(&mut self, cx: &mut Context<Self>) {
        self.set_dropdown_open(false, cx);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Vault Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |_pane, cx| {
                    let store = cx.global::<AppVaultStore>().0.clone();
                    match store.update(cx, |s, cx| s.register_and_activate_folder(folder, cx)) {
                        Ok(entry) => {
                            cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(format!(
                                "Vault: {}",
                                entry.name
                            ))));
                        }
                        Err(err) => {
                            cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                                "Vault error: {err}"
                            ))));
                        }
                    }
                });
            }
        })
        .detach();
    }

    fn select_row(&mut self, idx: usize, count: usize) {
        if count == 0 {
            self.selected_index = 0;
        } else {
            self.selected_index = idx.min(count - 1);
            self.scroll_handle.scroll_to_item(self.selected_index);
        }
    }

    fn switch_vault_by_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        let entry_name = cx
            .global::<AppConfigGlobal>()
            .0
            .vaults
            .get(idx)
            .map(|v| v.name.clone());
        let Some(entry_name) = entry_name else {
            return;
        };
        let store = cx.global::<AppVaultStore>().0.clone();
        match store.update(cx, |s, cx| s.switch_vault_by_name(&entry_name, cx)) {
            Ok(v) => {
                self.set_dropdown_open(false, cx);
                cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(format!(
                    "Vault: {}",
                    v.name
                ))));
            }
            Err(err) => {
                cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                    "Vault switch failed: {err}"
                ))));
            }
        }
    }

    fn expand_folder_and_record(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.expanded_dirs.insert(rel_path.to_string());
        let store = cx.global::<AppVaultStore>().0.clone();
        store.update(cx, |s, cx| s.record_opened_rel(rel_path, cx));
        let rows = self.visible_rows(cx);
        if let Some(idx) = rows.iter().position(|r| r.rel_path == rel_path) {
            self.selected_index = idx;
            self.scroll_handle.scroll_to_item(idx);
        }
        cx.notify();
    }

    /// Move the dragged entry into `dest_dir` (`""` for the vault root) and keep the tree
    /// selection, expansion state, and open editor pointed at the moved entry.
    fn handle_drop(&mut self, payload: &LibraryDrag, dest_dir: &str, cx: &mut Context<Self>) {
        if !is_valid_move_destination(&payload.rel_path, dest_dir) {
            return;
        }
        let store = cx.global::<AppVaultStore>().0.clone();
        let res = store.update(cx, |s, cx| s.move_entry(&payload.rel_path, dest_dir, cx));
        match res {
            Ok((_old_path, new_path)) => {
                if let Some(new_rel) = store
                    .read(cx)
                    .vault()
                    .and_then(|v| v.rel_path_of(&new_path))
                {
                    self.remap_expanded_dirs(&payload.rel_path, &new_rel);
                    for anc in VaultTree::ancestor_dirs(&new_rel) {
                        self.expanded_dirs.insert(anc);
                    }
                    let rows = self.visible_rows(cx);
                    if let Some(idx) = rows.iter().position(|r| r.rel_path == new_rel) {
                        self.select_row(idx, rows.len());
                    }
                }
                cx.notify();
                let dest_label = if dest_dir.is_empty() {
                    "vault root"
                } else {
                    dest_dir
                };
                cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(format!(
                    "Moved {} to {dest_label}",
                    payload.name
                ))));
            }
            Err(err) => {
                cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                    "Move failed: {err}"
                ))));
            }
        }
    }

    /// Rebase expanded-folder state from `old_rel` onto `new_rel` after a folder moves.
    fn remap_expanded_dirs(&mut self, old_rel: &str, new_rel: &str) {
        let prefix = format!("{old_rel}/");
        let moved: Vec<String> = self
            .expanded_dirs
            .iter()
            .filter(|d| d.as_str() == old_rel || d.starts_with(&prefix))
            .cloned()
            .collect();
        for dir in moved {
            self.expanded_dirs.remove(&dir);
            let suffix = &dir[old_rel.len()..];
            self.expanded_dirs.insert(format!("{new_rel}{suffix}"));
        }
    }

    fn activate_row(&mut self, idx: usize, new_window: bool, cx: &mut Context<Self>) {
        let rows = self.visible_rows(cx);
        let Some(row) = rows.get(idx).cloned() else {
            return;
        };
        self.selected_index = idx;
        if row.is_folder {
            if self.expanded_dirs.contains(&row.rel_path) {
                self.expanded_dirs.remove(&row.rel_path);
                cx.notify();
            } else {
                self.expand_folder_and_record(&row.rel_path, cx);
            }
        } else if row.is_asset {
            self.notice_asset_not_openable(&row, cx);
        } else {
            cx.emit(LibraryEvent::OpenNote {
                path: row.abs_path,
                new_window,
            });
        }
    }

    /// Image assets are listed for organization only; they are never sent to the text editor.
    fn notice_asset_not_openable(&self, row: &VisibleTreeRow, cx: &mut Context<Self>) {
        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(format!(
            "{} is an image asset; only Markdown notes open in the editor",
            row.name
        ))));
        cx.notify();
    }

    fn handle_inline_prompt_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;

        if matches!(self.inline_prompt, Some(InlinePrompt::ConfirmDelete { .. })) {
            match key {
                "enter" | "y" => self.commit_inline_prompt(cx),
                "escape" | "n" => self.set_inline_prompt(None, cx),
                _ => {}
            }
            return;
        }

        match key {
            "escape" => {
                self.set_inline_prompt(None, cx);
            }
            "enter" => {
                self.commit_inline_prompt(cx);
            }
            "backspace" => {
                if let Some(buf) = self.inline_prompt_input_mut() {
                    buf.pop();
                    cx.notify();
                }
            }
            _ => {
                if mods.control || mods.platform || mods.alt {
                    return;
                }
                if let Some(kc) = event.keystroke.key_char.as_deref() {
                    if let Some(buf) = self.inline_prompt_input_mut() {
                        for ch in kc.chars().filter(|c| !c.is_control()) {
                            buf.push(ch);
                        }
                        cx.notify();
                    }
                } else if key == "space"
                    && let Some(buf) = self.inline_prompt_input_mut()
                {
                    buf.push(' ');
                    cx.notify();
                }
            }
        }
    }

    fn inline_prompt_input_mut(&mut self) -> Option<&mut String> {
        match self.inline_prompt.as_mut()? {
            InlinePrompt::NewNote { input, .. }
            | InlinePrompt::NewFolder { input, .. }
            | InlinePrompt::Rename { input, .. }
            | InlinePrompt::Move { input, .. } => Some(input),
            InlinePrompt::ConfirmDelete { .. } => None,
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();

        // Allow global Cmd shortcuts (except Cmd+Enter which opens in a new window).
        if mods.platform && key != "enter" {
            return;
        }

        // Context menu captures navigation/selection keys when open.
        if let Some(menu) = self.context_menu.clone() {
            let count = menu.items.len();
            match (key, mods.shift, mods.control) {
                ("escape", _, _) => {
                    self.set_context_menu(None, cx);
                }
                ("j", false, false) | ("down", _, _) => {
                    if let Some(m) = self.context_menu.as_mut()
                        && count > 0
                    {
                        m.selected_index = (m.selected_index + 1) % count;
                        cx.notify();
                    }
                }
                ("k", false, false) | ("up", _, _) => {
                    if let Some(m) = self.context_menu.as_mut()
                        && count > 0
                    {
                        m.selected_index = (m.selected_index + count - 1) % count;
                        cx.notify();
                    }
                }
                ("enter", _, _) => {
                    if let Some(item) = menu.items.get(menu.selected_index) {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                ("a", false, false) => {
                    if let Some(item) = menu
                        .items
                        .iter()
                        .find(|i| matches!(i.action, ContextMenuAction::NewNote { .. }))
                    {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                ("a", true, false) => {
                    if let Some(item) = menu
                        .items
                        .iter()
                        .find(|i| matches!(i.action, ContextMenuAction::NewFolder { .. }))
                    {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                ("r", false, false) => {
                    if let Some(item) = menu
                        .items
                        .iter()
                        .find(|i| matches!(i.action, ContextMenuAction::Rename { .. }))
                    {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                ("m", false, false) => {
                    if let Some(item) = menu
                        .items
                        .iter()
                        .find(|i| matches!(i.action, ContextMenuAction::Move { .. }))
                    {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                ("d", false, false) => {
                    if let Some(item) = menu
                        .items
                        .iter()
                        .find(|i| matches!(i.action, ContextMenuAction::Trash { .. }))
                    {
                        self.execute_context_menu_action(item.action.clone(), window, cx);
                    }
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // Inline prompt captures all typing first.
        if self.inline_prompt.is_some() {
            self.handle_inline_prompt_key(event, cx);
            cx.stop_propagation();
            return;
        }

        if self.vault_dropdown_open {
            if let Some(vault_idx) = ctrl_digit_index(key, mods.shift, mods.control, mods.alt) {
                self.switch_vault_by_index(vault_idx, cx);
                cx.stop_propagation();
                return;
            }
            let vault_names: Vec<String> = cx
                .global::<AppConfigGlobal>()
                .0
                .vaults
                .iter()
                .map(|v| v.name.clone())
                .collect();
            let total_items = vault_names.len() + 1; // vaults + Add Vault
            match (key, mods.shift, mods.control) {
                ("escape", _, _) | ("v", false, false) => {
                    self.set_dropdown_open(false, cx);
                }
                ("j", false, false) | ("down", _, _) => {
                    self.vault_dropdown_index = (self.vault_dropdown_index + 1) % total_items;
                    cx.notify();
                }
                ("k", false, false) | ("up", _, _) => {
                    self.vault_dropdown_index =
                        (self.vault_dropdown_index + total_items - 1) % total_items;
                    cx.notify();
                }
                ("enter", _, _) => {
                    let idx = self.vault_dropdown_index;
                    if idx < vault_names.len() {
                        let entry_name = vault_names[idx].clone();
                        let store = cx.global::<AppVaultStore>().0.clone();
                        match store.update(cx, |s, cx| s.switch_vault_by_name(&entry_name, cx)) {
                            Ok(v) => {
                                self.set_dropdown_open(false, cx);
                                cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(format!(
                                    "Vault: {}",
                                    v.name
                                ))));
                            }
                            Err(err) => {
                                cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(format!(
                                    "Vault switch failed: {err}"
                                ))));
                            }
                        }
                    } else {
                        self.prompt_add_vault_folder(cx);
                    }
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        let rows = self.visible_rows(cx);
        let count = rows.len();

        // Handle `gg` chord.
        if self.pending_g {
            self.pending_g = false;
            if key == "g" && !mods.shift && !mods.control {
                self.select_row(0, count);
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        if let Some(vault_idx) = ctrl_digit_index(key, mods.shift, mods.control, mods.alt) {
            self.switch_vault_by_index(vault_idx, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(folder_idx) = shift_digit_index(key, mods.shift, mods.control, mods.alt) {
            if let Some((row_idx, _)) = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.is_folder)
                .nth(folder_idx)
            {
                self.activate_row(row_idx, false, cx);
            }
            cx.stop_propagation();
            return;
        }
        if let Some(note_idx) = unshifted_digit_index(key, mods.shift, mods.control, mods.alt) {
            if let Some((row_idx, _)) = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.is_folder && !r.is_asset)
                .nth(note_idx)
            {
                self.activate_row(row_idx, false, cx);
            }
            cx.stop_propagation();
            return;
        }

        match (key, mods.shift, mods.control) {
            ("escape", _, _) => {
                cx.emit(LibraryEvent::ReturnFocusToEditor);
            }
            ("j", false, false) | ("down", _, _) => {
                if count > 0 {
                    self.select_row((self.selected_index + 1).min(count - 1), count);
                    cx.notify();
                }
            }
            ("k", false, false) | ("up", _, _) => {
                if count > 0 {
                    self.select_row(self.selected_index.saturating_sub(1), count);
                    cx.notify();
                }
            }
            ("g", false, false) => {
                self.pending_g = true;
            }
            ("g", true, false) => {
                if count > 0 {
                    self.select_row(count - 1, count);
                    cx.notify();
                }
            }
            ("l", false, false) | ("right", _, _) => {
                if let Some(row) = rows.get(self.selected_index) {
                    if row.is_folder {
                        if !row.is_expanded {
                            let rel_path = row.rel_path.clone();
                            self.expand_folder_and_record(&rel_path, cx);
                        } else if self.selected_index + 1 < count
                            && rows[self.selected_index + 1].depth > row.depth
                        {
                            self.select_row(self.selected_index + 1, count);
                            cx.notify();
                        }
                    } else if row.is_asset {
                        let row = row.clone();
                        self.notice_asset_not_openable(&row, cx);
                    } else {
                        cx.emit(LibraryEvent::OpenNote {
                            path: row.abs_path.clone(),
                            new_window: false,
                        });
                    }
                }
            }
            ("h", false, false) | ("left", _, _) => {
                if let Some(row) = rows.get(self.selected_index) {
                    if row.is_folder && row.is_expanded {
                        self.expanded_dirs.remove(&row.rel_path);
                        cx.notify();
                    } else {
                        let parent = VaultTree::parent_rel(&row.rel_path);
                        if !parent.is_empty()
                            && let Some(p_idx) = rows.iter().position(|r| r.rel_path == parent)
                        {
                            self.select_row(p_idx, count);
                            cx.notify();
                        }
                    }
                }
            }
            ("enter", _, _) => {
                self.activate_row(self.selected_index, mods.platform || mods.shift, cx);
            }
            ("o", false, false) => {
                if let Some(row) = rows.get(self.selected_index)
                    && !row.is_folder
                    && !row.is_asset
                {
                    cx.emit(LibraryEvent::OpenNote {
                        path: row.abs_path.clone(),
                        new_window: true,
                    });
                }
            }
            ("v", false, false) => {
                self.set_dropdown_open(true, cx);
            }
            ("a", false, false) => self.start_new_note(window, cx),
            ("a", true, false) => self.start_new_folder(window, cx),
            ("r", false, false) => self.start_rename_selected(window, cx),
            ("m", false, false) => self.start_move_selected(window, cx),
            ("d", false, false) | ("backspace", false, false) => {
                self.start_delete_selected(window, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn is_same_path(a: &Path, b: &Path) -> bool {
        if a == b {
            return true;
        }
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(ca), Ok(cb)) => ca == cb,
            _ => false,
        }
    }
}

impl Focusable for LibraryPane {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LibraryPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<AppTheme>().0.clone();
        let mono: SharedString = cx
            .global::<AppConfigGlobal>()
            .0
            .appearance
            .mono_font_family
            .clone()
            .into();
        let vaults = cx.global::<AppConfigGlobal>().0.vaults.clone();
        let active_vault = cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .cloned();
        let rows = self.visible_rows(cx);
        let is_focused = self.focus_handle.is_focused(window);

        let vault_title = active_vault
            .as_ref()
            .map(|v| v.name.clone())
            .unwrap_or_else(|| "No Vault".to_string());

        // 1. Top Vault Switcher header.
        let header = sharp_div()
            .id("library-vault-switcher")
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_3))
            .border_b_1()
            .border_color(theme_color(theme.borders.subtle))
            .bg(theme_color(theme.surfaces.pane))
            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
            .cursor_pointer()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    this.focus_handle.focus(window);
                    let next = !this.vault_dropdown_open;
                    this.set_dropdown_open(next, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                sharp_div()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        sharp_div()
                            .text_size(px(10.0))
                            .text_color(theme_color(theme.text.muted))
                            .child("VAULT"),
                    )
                    .child(
                        sharp_div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .overflow_hidden()
                            .child(vault_title),
                    ),
            )
            .child(
                sharp_div()
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.secondary))
                    .child(if self.vault_dropdown_open {
                        "▴"
                    } else {
                        "▾"
                    }),
            );

        // 2. Inline Vault Dropdown (rendered strictly inside the Left Pane bounds).
        let dropdown_el = if self.vault_dropdown_open {
            let mut list = sharp_div()
                .w_full()
                .bg(theme_color(theme.surfaces.overlay))
                .border_b_1()
                .border_color(theme_color(theme.borders.default))
                .flex()
                .flex_col();

            for (i, entry) in vaults.iter().enumerate() {
                let is_active = active_vault
                    .as_ref()
                    .is_some_and(|a| a.name.eq_ignore_ascii_case(&entry.name));
                let is_selected = i == self.vault_dropdown_index;
                let entry_name = entry.name.clone();
                let indicator = if is_active { "■" } else { " " };
                let shortcut_hint = if i < 9 {
                    format!("^{}", i + 1)
                } else {
                    String::new()
                };
                list = list.child(
                    sharp_div()
                        .id(("vault-opt", i))
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .cursor_pointer()
                        .bg(if is_selected || is_active {
                            theme_color(theme.surfaces.active)
                        } else {
                            theme_color(theme.surfaces.overlay)
                        })
                        .border_l_2()
                        .border_color(if is_selected {
                            theme_color(theme.borders.focused)
                        } else if is_active {
                            theme_color(theme.surfaces.active)
                        } else {
                            theme_color(theme.surfaces.overlay)
                        })
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(12.0))
                        .text_color(if is_active {
                            theme_color(theme.text.accent)
                        } else {
                            theme_color(theme.text.primary)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                let store = cx.global::<AppVaultStore>().0.clone();
                                match store
                                    .update(cx, |s, cx| s.switch_vault_by_name(&entry_name, cx))
                                {
                                    Ok(v) => {
                                        this.set_dropdown_open(false, cx);
                                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::info(
                                            format!("Vault: {}", v.name),
                                        )));
                                    }
                                    Err(err) => {
                                        cx.emit(LibraryEvent::StatusNotice(StatusMessage::error(
                                            format!("Vault switch failed: {err}"),
                                        )));
                                    }
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            sharp_div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(SPACE_2))
                                .overflow_hidden()
                                .child(
                                    sharp_div()
                                        .w(px(SPACE_3))
                                        .flex_shrink_0()
                                        .text_size(px(9.0))
                                        .text_color(theme_color(theme.text.accent))
                                        .child(indicator),
                                )
                                .child(entry.name.clone()),
                        )
                        .child(
                            sharp_div()
                                .flex_shrink_0()
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.muted))
                                .child(shortcut_hint),
                        ),
                );
            }

            let add_selected = self.vault_dropdown_index == vaults.len();
            list = list
                .child(
                    sharp_div()
                        .w_full()
                        .h(px(1.0))
                        .bg(theme_color(theme.borders.subtle)),
                )
                .child(
                    sharp_div()
                        .id("vault-add-folder")
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .cursor_pointer()
                        .bg(if add_selected {
                            theme_color(theme.surfaces.active)
                        } else {
                            theme_color(theme.surfaces.overlay)
                        })
                        .border_l_2()
                        .border_color(if add_selected {
                            theme_color(theme.borders.focused)
                        } else {
                            theme_color(theme.surfaces.overlay)
                        })
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .text_size(px(12.0))
                        .text_color(theme_color(theme.text.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _ev, _window, cx| {
                                this.prompt_add_vault_folder(cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child("Add Vault"),
                );

            Some(list)
        } else {
            None
        };

        // 3. Optional inline prompt (create / rename / move / confirm trash).
        let prompt_el = self.inline_prompt.as_ref().map(|prompt| match prompt {
            InlinePrompt::ConfirmDelete { display_name, .. } => sharp_div()
                .w_full()
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .bg(theme_color(theme.surfaces.overlay))
                .border_b_1()
                .border_color(theme_color(theme.status.error))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    sharp_div()
                        .text_size(px(12.0))
                        .text_color(theme_color(theme.text.primary))
                        .child(format!("Move '{display_name}' to Trash?")),
                )
                .child(
                    sharp_div()
                        .flex()
                        .flex_row()
                        .gap(px(SPACE_2))
                        .child(
                            sharp_div()
                                .id("lib-confirm-trash-yes")
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.status.error))
                                .text_color(theme_color(theme.surfaces.pane))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.commit_inline_prompt(cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Move to Trash (y)"),
                        )
                        .child(
                            sharp_div()
                                .id("lib-confirm-trash-no")
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .bg(theme_color(theme.surfaces.active))
                                .text_color(theme_color(theme.text.primary))
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.set_inline_prompt(None, cx);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child("Cancel (Esc)"),
                        ),
                ),
            InlinePrompt::NewNote { parent_rel, input }
            | InlinePrompt::NewFolder { parent_rel, input } => {
                let is_note = matches!(prompt, InlinePrompt::NewNote { .. });
                let label = if parent_rel.is_empty() {
                    if is_note {
                        "New Note (root)".to_string()
                    } else {
                        "New Folder (root)".to_string()
                    }
                } else if is_note {
                    format!("New Note in {parent_rel}/")
                } else {
                    format!("New Folder in {parent_rel}/")
                };
                render_text_prompt_box(&label, input, &theme)
            }
            InlinePrompt::Rename { input, .. } => {
                render_text_prompt_box("Rename to", input, &theme)
            }
            InlinePrompt::Move { rel_path, input } => {
                let label = format!("Move '{rel_path}' to folder (empty = root)");
                render_text_prompt_box(&label, input, &theme)
            }
        });

        // 4. Scrollable collapsible folder/note tree (or empty state).
        let mut tree_body = div()
            .id("library-tree-scroll")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.open_root_context_menu(ev.position, window, cx);
                    cx.stop_propagation();
                }),
            );

        if active_vault.is_none() {
            tree_body = tree_body.child(
                sharp_div()
                    .px(px(SPACE_4))
                    .py(px(SPACE_4))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    .child(
                        sharp_div()
                            .text_size(px(12.0))
                            .text_color(theme_color(theme.text.secondary))
                            .child("No vault selected. Register a local folder of Markdown notes to browse and organize your writing."),
                    )
                    .child(
                        sharp_div()
                            .id("lib-empty-add-vault")
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .bg(theme_color(theme.surfaces.active))
                            .border_1()
                            .border_color(theme_color(theme.borders.focused))
                            .text_size(px(12.0))
                            .text_color(theme_color(theme.text.primary))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _ev, _window, cx| {
                                    this.prompt_add_vault_folder(cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Add Vault"),
                    ),
            );
        } else if rows.is_empty() {
            tree_body = tree_body.child(
                sharp_div()
                    .px(px(SPACE_4))
                    .py(px(SPACE_4))
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.muted))
                    .child("Vault is empty. Right-click or press 'a' to create your first Markdown file."),
            );
        } else {
            let mut folder_num: usize = 0;
            let mut note_num: usize = 0;
            for (idx, row) in rows.iter().enumerate() {
                let is_selected = idx == self.selected_index;
                let is_active_doc = !row.is_folder
                    && !row.is_asset
                    && self
                        .active_file_path
                        .as_deref()
                        .is_some_and(|p| Self::is_same_path(p, &row.abs_path));

                let shortcut_label = if row.is_folder {
                    folder_num += 1;
                    if folder_num <= 9 {
                        format!("⇧{folder_num}")
                    } else {
                        String::new()
                    }
                } else if row.is_asset {
                    String::new()
                } else {
                    note_num += 1;
                    if note_num <= 9 {
                        format!("{note_num}")
                    } else {
                        String::new()
                    }
                };

                let tree_indent_px = row.depth as f32 * SPACE_4;
                let row_bg = if is_selected && is_focused {
                    theme_color(theme.surfaces.active)
                } else if is_selected {
                    theme_color(theme.surfaces.hover)
                } else {
                    theme_color(theme.surfaces.pane)
                };
                let text_col = if is_active_doc {
                    theme_color(theme.text.accent)
                } else if row.is_folder {
                    theme_color(theme.text.primary)
                } else {
                    theme_color(theme.text.secondary)
                };
                let glyph = if row.is_folder {
                    if row.is_expanded { "▾" } else { "▸" }
                } else if row.is_asset {
                    "▪"
                } else {
                    "·"
                };

                // Folders accept drops directly; notes and assets accept drops into their
                // containing folder. Invalid targets (self, descendant, same location) are
                // rejected by `can_drop`, so they get no highlight and the drop is ignored.
                let drop_dir = if row.is_folder {
                    row.rel_path.clone()
                } else {
                    VaultTree::parent_rel(&row.rel_path)
                };
                let drag_payload = LibraryDrag {
                    rel_path: row.rel_path.clone(),
                    name: row.display_name.clone(),
                };
                let drop_bg = theme_color(theme.surfaces.active);
                let drop_border = theme_color(theme.borders.focused);
                let can_drop_dir = drop_dir.clone();
                let drop_handler_dir = drop_dir.clone();

                let row_el = sharp_div()
                    .id(("library-row", idx))
                    .on_drag(drag_payload, |payload: &LibraryDrag, _offset, _window, cx| {
                        let label: SharedString = payload.name.clone().into();
                        cx.new(|_| LibraryDragPreview { label })
                    })
                    .can_drop(move |payload, _window, _cx| {
                        payload
                            .downcast_ref::<LibraryDrag>()
                            .is_some_and(|d| is_valid_move_destination(&d.rel_path, &can_drop_dir))
                    })
                    .drag_over::<LibraryDrag>(move |style, _payload, _window, _cx| {
                        style.bg(drop_bg).border_color(drop_border)
                    })
                    .on_drop(cx.listener(move |this, payload: &LibraryDrag, _window, cx| {
                        this.handle_drop(payload, &drop_handler_dir, cx);
                    }))
                    .w_full()
                    .pl(px(SPACE_2))
                    .pr(px(SPACE_2))
                    .py(px(SPACE_1))
                    .bg(row_bg)
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_l_2()
                    .border_color(if is_active_doc {
                        theme_color(theme.borders.focused)
                    } else {
                        row_bg
                    })
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_2))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev: &MouseDownEvent, window, cx| {
                            this.dismiss_context_menu(cx);
                            this.focus_handle.focus(window);
                            cx.stop_propagation();
                        }),
                    )
                    // Activate on release so a press-and-drag moves the entry without opening
                    // it or toggling a folder.
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _window, cx| {
                        this.activate_row(idx, ev.modifiers().platform, cx);
                        cx.stop_propagation();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.open_row_context_menu(idx, ev.position, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        sharp_div()
                            .w(px(SPACE_4 + SPACE_2))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_size(px(10.0))
                            .text_color(theme_color(theme.text.muted))
                            .child(shortcut_label),
                    )
                    .child(
                        sharp_div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(tree_indent_px))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .overflow_hidden()
                            .child(
                                sharp_div()
                                    .w(px(SPACE_3))
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme_color(theme.text.muted))
                                    .child(glyph),
                            )
                            .child(
                                sharp_div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(if row.is_folder || is_active_doc {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(text_col)
                                    .child(row.display_name.clone()),
                            ),
                    );

                tree_body = tree_body.child(row_el);
            }

            // Dedicated empty-space drop target below the rows so dropping on empty space
            // moves nested entries to the vault root without catching rejected drops from rows.
            let root_drop_bg = theme_color(theme.surfaces.active);
            let root_drop_border = theme_color(theme.borders.focused);
            tree_body = tree_body.child(
                sharp_div()
                    .id("library-root-drop-zone")
                    .flex_1()
                    .min_h(px(SPACE_4 * 2.0))
                    .w_full()
                    .border_t_1()
                    .border_color(theme_color(theme.surfaces.pane))
                    .can_drop(|payload, _window, _cx| {
                        payload
                            .downcast_ref::<LibraryDrag>()
                            .is_some_and(|d| is_valid_move_destination(&d.rel_path, ""))
                    })
                    .drag_over::<LibraryDrag>(move |style, _payload, _window, _cx| {
                        style.bg(root_drop_bg).border_color(root_drop_border)
                    })
                    .on_drop(cx.listener(|this, payload: &LibraryDrag, _window, cx| {
                        this.handle_drop(payload, "", cx);
                    })),
            );
        }

        // 5. Optional sharp-cornered right-click context menu overlay.
        let context_menu_el = self.context_menu.as_ref().map(|menu| {
            let viewport_size = window.viewport_size();
            let pane_width = clamp_pane_width(
                cx.global::<AppStateGlobal>().0.left_pane_width_px,
                Some(f32::from(viewport_size.width)),
            );
            let viewport_height = f32::from(viewport_size.height);
            let est_height = (menu.items.len() as f32) * 28.0 + 16.0;
            let max_x = (pane_width - CONTEXT_MENU_WIDTH_PX - SPACE_2).max(SPACE_2);
            let max_y = (viewport_height - est_height - SPACE_2).max(SPACE_2);
            let menu_x = f32::from(menu.position.x).clamp(SPACE_2, max_x);
            let menu_y = f32::from(menu.position.y).clamp(SPACE_2, max_y);

            let mut menu_box = sharp_div()
                .id("library-context-menu")
                .absolute()
                .left(px(menu_x))
                .top(px(menu_y))
                .w(px(CONTEXT_MENU_WIDTH_PX))
                .p(px(MIN_BORDER_TEXT_INSET_PX))
                .bg(theme_color(theme.surfaces.modal))
                .border_1()
                .border_color(theme_color(theme.borders.focused))
                .flex()
                .flex_col()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

            for (idx, item) in menu.items.iter().enumerate() {
                if item.separator_before {
                    menu_box = menu_box.child(
                        sharp_div()
                            .w_full()
                            .h(px(1.0))
                            .my(px(MIN_BORDER_TEXT_INSET_PX))
                            .bg(theme_color(theme.borders.subtle)),
                    );
                }

                let is_selected = idx == menu.selected_index;
                let action = item.action.clone();
                let label_color = if item.is_destructive {
                    theme_color(theme.status.error)
                } else {
                    theme_color(theme.text.primary)
                };

                menu_box = menu_box.child(
                    sharp_div()
                        .id(("library-ctx-item", idx))
                        .w_full()
                        .px(px(SPACE_3))
                        .py(px(SPACE_1))
                        .cursor_pointer()
                        .bg(if is_selected {
                            theme_color(theme.surfaces.active)
                        } else {
                            theme_color(theme.surfaces.modal)
                        })
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, window, cx| {
                                this.execute_context_menu_action(action.clone(), window, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(
                            sharp_div()
                                .text_size(px(12.0))
                                .text_color(label_color)
                                .child(item.label),
                        )
                        .child(
                            sharp_div()
                                .text_size(px(10.0))
                                .text_color(theme_color(theme.text.muted))
                                .child(item.shortcut),
                        ),
                );
            }

            sharp_div()
                .id("library-context-menu-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _ev, _window, cx| {
                        this.set_context_menu(None, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _ev, _window, cx| {
                        this.set_context_menu(None, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(menu_box)
        });

        let mut root = sharp_div()
            .relative()
            .size_full()
            .bg(theme_color(theme.surfaces.pane))
            .text_color(theme_color(theme.text.primary))
            .font_family(mono)
            .key_context("LibraryPane")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .child(header);

        if let Some(dd) = dropdown_el {
            root = root.child(dd);
        }
        if let Some(pr) = prompt_el {
            root = root.child(pr);
        }

        root = root.child(tree_body);

        if let Some(ctx_menu) = context_menu_el {
            root = root.child(ctx_menu);
        }

        root
    }
}

fn render_text_prompt_box(label: &str, value: &str, theme: &ccw_core::theme::Theme) -> gpui::Div {
    sharp_div()
        .w_full()
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .bg(theme_color(theme.surfaces.overlay))
        .border_b_1()
        .border_color(theme_color(theme.borders.focused))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            sharp_div()
                .text_size(px(10.0))
                .text_color(theme_color(theme.text.secondary))
                .child(label.to_string()),
        )
        .child(
            sharp_div()
                .w_full()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .bg(theme_color(theme.surfaces.canvas))
                .border_1()
                .border_color(theme_color(theme.borders.focused))
                .flex()
                .flex_row()
                .items_center()
                .text_size(px(12.0))
                .text_color(theme_color(theme.text.primary))
                .child(value.to_string())
                .child(
                    sharp_div()
                        .w(px(2.0))
                        .h(px(14.0))
                        .bg(theme_color(theme.cursor.insert)),
                ),
        )
}
