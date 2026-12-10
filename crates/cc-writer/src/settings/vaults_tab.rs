//! Vaults tab of the unified Settings view.
//!
//! Covers registering an existing folder as a vault, creating a new vault directory
//! (with `.ccwriter/` metadata), switching active vault, setting default vault,
//! revealing in Finder, non-destructive removal from the vault registry, and the Library
//! sort order for folders, subfolders, and notes.

use super::{
    ActiveTextField, SettingsEvent, SettingsModal, section_header, setting_row, sharp_text_input,
};
use crate::ui::{
    AppConfigGlobal, MIN_BORDER_TEXT_INSET_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5,
    sharp_div, theme_color,
};
use crate::vault_store::AppVaultStore;
use ccw_core::config::LibrarySortOrder;
use ccw_core::theme::Theme;
use gpui::{AnyElement, Context, FontWeight, MouseButton, Styled, div, prelude::*, px};

impl SettingsModal {
    pub(super) fn render_vaults_tab(
        &mut self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vaults = cx.global::<AppConfigGlobal>().0.vaults.clone();
        let default_vault = cx.global::<AppConfigGlobal>().0.default_vault.clone();
        let active_vault_name = cx
            .global::<AppVaultStore>()
            .0
            .read(cx)
            .active_vault()
            .map(|v| v.name.clone());

        // Action bar
        let action_bar = sharp_div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                sharp_div()
                    .id("vaults-register-existing")
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.active))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.focused))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme_color(theme.text.primary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            this.creating_vault = false;
                            this.confirm_remove_vault = None;
                            this.prompt_register_existing_vault(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child("+ Register Existing Folder…"),
            )
            .child(
                sharp_div()
                    .id("vaults-create-new")
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .bg(theme_color(theme.surfaces.pane))
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.primary))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _window, cx| {
                            this.creating_vault = !this.creating_vault;
                            this.confirm_remove_vault = None;
                            if this.creating_vault {
                                this.new_vault_name.clear();
                                this.active_field = Some(ActiveTextField::NewVaultName);
                            } else {
                                this.active_field = None;
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    )
                    .child("+ Create New Vault…"),
            );

        // Optional inline "Create New Vault" prompt
        let create_panel = if self.creating_vault {
            let focused = self.active_field == Some(ActiveTextField::NewVaultName);
            Some(
                sharp_div()
                    .w_full()
                    .p(px(SPACE_3))
                    .bg(theme_color(theme.surfaces.overlay))
                    .border_1()
                    .border_color(theme_color(theme.borders.focused))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        sharp_div()
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.secondary))
                            .child("Enter a name for the new vault folder, then choose its parent directory on disk:"),
                    )
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                sharp_text_input(
                                    "vaults-new-name-input",
                                    &self.new_vault_name,
                                    "e.g. Writing Notes",
                                    focused,
                                    theme,
                                )
                                .flex_1()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.active_field = Some(ActiveTextField::NewVaultName);
                                        cx.notify();
                                        cx.stop_propagation();
                                    }),
                                ),
                            )
                            .child(
                                sharp_div()
                                    .id("vaults-create-pick-parent")
                                    .px(px(SPACE_3))
                                    .py(px(SPACE_1))
                                    .bg(theme_color(theme.status.accent))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme_color(theme.surfaces.canvas))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.prompt_create_new_vault_folder(cx);
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Choose Parent Folder…"),
                            )
                            .child(
                                sharp_div()
                                    .id("vaults-create-cancel")
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .bg(theme_color(theme.surfaces.active))
                                    .text_size(px(11.0))
                                    .text_color(theme_color(theme.text.primary))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _ev, _window, cx| {
                                            this.creating_vault = false;
                                            this.new_vault_name.clear();
                                            this.active_field = None;
                                            cx.notify();
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child("Cancel"),
                            ),
                    ),
            )
        } else {
            None
        };

        // Library sort order (folders, subfolders, and notes across the Library tree)
        let library_sort = cx.global::<AppConfigGlobal>().0.library.sort_order;
        let mut library_sort_ctrl = sharp_div().flex().flex_row().items_center();
        for (i, order) in LibrarySortOrder::ALL.iter().copied().enumerate() {
            let active = library_sort == order;
            library_sort_ctrl = library_sort_ctrl.child(
                sharp_div()
                    .id(("lib-sort-opt", i))
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .bg(if active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                    .border_1()
                    .border_color(if active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .text_size(px(12.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        theme_color(theme.text.primary)
                    } else {
                        theme_color(theme.text.secondary)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _window, cx| {
                            this.set_library_sort_order(order, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(order.label()),
            );
        }
        let library_section = sharp_div().flex().flex_col().child(section_header(
            "Library",
            "Order of folders, subfolders, and notes in the Library tree. Folders always list before notes.",
            theme,
        ))
        .child(setting_row(
            "Sort Order",
            "Recently Opened lists the latest-used items first. Alphabetical orders by name.",
            theme,
            library_sort_ctrl,
        ));

        // Registered Vaults list
        let mut vault_cards = sharp_div().w_full().flex().flex_col().gap(px(SPACE_2));

        if vaults.is_empty() {
            vault_cards = vault_cards.child(
                sharp_div()
                    .w_full()
                    .p(px(SPACE_4))
                    .bg(theme_color(theme.surfaces.pane))
                    .border_1()
                    .border_color(theme_color(theme.borders.default))
                    .text_size(px(12.0))
                    .text_color(theme_color(theme.text.secondary))
                    .child("No vaults registered yet. Register an existing Markdown folder or create a new vault to organize notes, sidecar comments, and plain-Markdown archives."),
            );
        } else {
            for (idx, entry) in vaults.iter().enumerate() {
                let is_active = active_vault_name
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(&entry.name));
                let is_default = default_vault
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&entry.name));
                let is_confirming_remove = self
                    .confirm_remove_vault
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&entry.name));
                let exists_on_disk = self.vault_exists.get(&entry.path).copied().unwrap_or(true);

                let name_for_switch = entry.name.clone();
                let name_for_default = entry.name.clone();
                let name_for_remove = entry.name.clone();
                let name_for_confirm = entry.name.clone();
                let path_for_reveal = entry.path.clone();

                let mut badges = sharp_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        sharp_div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.primary))
                            .child(entry.name.clone()),
                    );

                if is_active {
                    badges = badges.child(
                        sharp_div()
                            .px(px(SPACE_2))
                            .py(px(MIN_BORDER_TEXT_INSET_PX))
                            .bg(theme_color(theme.status.accent))
                            .text_size(px(9.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.surfaces.canvas))
                            .child("ACTIVE"),
                    );
                }

                if is_default {
                    badges = badges.child(
                        sharp_div()
                            .px(px(SPACE_2))
                            .py(px(MIN_BORDER_TEXT_INSET_PX))
                            .bg(theme_color(theme.surfaces.overlay))
                            .border_1()
                            .border_color(theme_color(theme.borders.default))
                            .text_size(px(9.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme_color(theme.text.accent))
                            .child("DEFAULT"),
                    );
                }

                if !exists_on_disk {
                    badges = badges.child(
                        sharp_div()
                            .px(px(SPACE_2))
                            .py(px(MIN_BORDER_TEXT_INSET_PX))
                            .bg(theme_color(theme.surfaces.overlay))
                            .border_1()
                            .border_color(theme_color(theme.status.warning))
                            .text_size(px(9.0))
                            .text_color(theme_color(theme.status.warning))
                            .child("FOLDER MISSING"),
                    );
                }

                let mut btns = sharp_div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_1));

                if !is_active {
                    btns = btns.child(
                        sharp_div()
                            .id(("vault-switch", idx))
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .bg(theme_color(theme.surfaces.active))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .border_1()
                            .border_color(theme_color(theme.borders.focused))
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.primary))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _ev, _window, cx| {
                                    let store = cx.global::<AppVaultStore>().0.clone();
                                    match store.update(cx, |s, cx| {
                                        s.switch_vault_by_name(&name_for_switch, cx)
                                    }) {
                                        Ok(v) => {
                                            this.reload_dictionaries(cx);
                                            cx.emit(SettingsEvent::SyncAllWindows {
                                                reproof: true,
                                                restats: false,
                                                realign_typewriter: false,
                                            });
                                            this.set_info(format!("Switched to '{}'", v.name), cx);
                                        }
                                        Err(err) => {
                                            this.set_error(format!("Switch failed: {err}"), cx);
                                        }
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Switch"),
                    );
                }

                if !is_default {
                    btns = btns.child(
                        sharp_div()
                            .id(("vault-default", idx))
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .bg(theme_color(theme.surfaces.overlay))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .border_1()
                            .border_color(theme_color(theme.borders.default))
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.secondary))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _ev, _window, cx| {
                                    let store = cx.global::<AppVaultStore>().0.clone();
                                    match store.update(cx, |s, cx| {
                                        s.set_default_vault_by_name(&name_for_default, cx)
                                    }) {
                                        Ok(()) => {
                                            this.set_info(
                                                format!("Default vault: {name_for_default}"),
                                                cx,
                                            );
                                        }
                                        Err(err) => {
                                            this.set_error(format!("Update failed: {err}"), cx);
                                        }
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Set Default"),
                    );
                }

                if exists_on_disk {
                    btns = btns.child(
                        sharp_div()
                            .id(("vault-reveal", idx))
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .bg(theme_color(theme.surfaces.overlay))
                            .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                            .border_1()
                            .border_color(theme_color(theme.borders.default))
                            .text_size(px(11.0))
                            .text_color(theme_color(theme.text.secondary))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |_this, _ev, _window, cx| {
                                    cx.reveal_path(&path_for_reveal);
                                    cx.stop_propagation();
                                }),
                            )
                            .child("Finder"),
                    );
                }

                btns = btns.child(
                    sharp_div()
                        .id(("vault-remove", idx))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .bg(theme_color(theme.surfaces.overlay))
                        .hover(|s| s.bg(theme_color(theme.surfaces.hover)))
                        .border_1()
                        .border_color(theme_color(theme.borders.subtle))
                        .text_size(px(11.0))
                        .text_color(theme_color(theme.status.error))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _ev, _window, cx| {
                                this.confirm_remove_vault = Some(name_for_remove.clone());
                                cx.notify();
                                cx.stop_propagation();
                            }),
                        )
                        .child("Remove"),
                );

                let mut card = sharp_div()
                    .w_full()
                    .p(px(SPACE_3))
                    .bg(if is_active {
                        theme_color(theme.surfaces.active)
                    } else {
                        theme_color(theme.surfaces.pane)
                    })
                    .border_1()
                    .border_color(if is_active {
                        theme_color(theme.borders.focused)
                    } else {
                        theme_color(theme.borders.default)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        sharp_div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_3))
                            .child(
                                sharp_div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_1))
                                    .overflow_hidden()
                                    .child(badges)
                                    .child(
                                        sharp_div()
                                            .text_size(px(11.0))
                                            .text_color(theme_color(theme.text.secondary))
                                            .overflow_hidden()
                                            .child(entry.path.display().to_string()),
                                    ),
                            )
                            .child(btns),
                    );

                if is_confirming_remove {
                    card = card.child(
                        sharp_div()
                            .w_full()
                            .pt(px(SPACE_2))
                            .border_t_1()
                            .border_color(theme_color(theme.status.warning))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                sharp_div()
                                    .text_size(px(11.0))
                                    .text_color(theme_color(theme.status.warning))
                                    .child("Remove from CC Writer list? Your folder and .md files on disk are NEVER deleted."),
                            )
                            .child(
                                sharp_div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(SPACE_2))
                                    .child(
                                        sharp_div()
                                            .id(("vault-rm-yes", idx))
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_1))
                                            .bg(theme_color(theme.status.error))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme_color(theme.surfaces.canvas))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _ev, _window, cx| {
                                                    let store =
                                                        cx.global::<AppVaultStore>().0.clone();
                                                    match store.update(cx, |s, cx| {
                                                        s.remove_vault_by_name(
                                                            &name_for_confirm,
                                                            cx,
                                                        )
                                                    }) {
                                                        Ok(()) => {
                                                            this.confirm_remove_vault = None;
                                                            this.reload_dictionaries(cx);
                                                            this.refresh_vault_exists(cx);
                                                            cx.emit(
                                                                SettingsEvent::SyncAllWindows {
                                                                    reproof: true,
                                                                    restats: false,
                                                                    realign_typewriter: false,
                                                                },
                                                            );
                                                            this.set_info(
                                                                format!(
                                                                    "Removed '{}' from list (files kept on disk)",
                                                                    name_for_confirm
                                                                ),
                                                                cx,
                                                            );
                                                        }
                                                        Err(err) => {
                                                            this.set_error(
                                                                format!("Remove failed: {err}"),
                                                                cx,
                                                            );
                                                        }
                                                    }
                                                    cx.stop_propagation();
                                                }),
                                            )
                                            .child("Remove from List"),
                                    )
                                    .child(
                                        sharp_div()
                                            .id(("vault-rm-no", idx))
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_1))
                                            .bg(theme_color(theme.surfaces.overlay))
                                            .text_size(px(11.0))
                                            .text_color(theme_color(theme.text.primary))
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _ev, _window, cx| {
                                                    this.confirm_remove_vault = None;
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }),
                                            )
                                            .child("Cancel"),
                                    ),
                            ),
                    );
                }

                vault_cards = vault_cards.child(card);
            }
        }

        let mut root = div()
            .id("settings-vaults-scroll")
            .rounded_none()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.vaults_scroll)
            .p(px(SPACE_5))
            .flex()
            .flex_col()
            .gap(px(SPACE_4))
            .child(section_header(
                "Vaults",
                "Each vault is a plain folder of Markdown files. CC Writer metadata lives cleanly in <vault>/.ccwriter/.",
                theme,
            ))
            .child(action_bar);

        if let Some(panel) = create_panel {
            root = root.child(panel);
        }

        root.child(library_section)
            .child(vault_cards)
            .into_any_element()
    }
}

impl SettingsModal {
    /// Apply a Library sort order: update config, re-sort the shared Library tree, and persist.
    pub(super) fn set_library_sort_order(
        &mut self,
        order: LibrarySortOrder,
        cx: &mut Context<Self>,
    ) {
        if cx.global::<AppConfigGlobal>().0.library.sort_order == order {
            return;
        }
        cx.global_mut::<AppConfigGlobal>().0.library.sort_order = order;
        let store = cx.global::<AppVaultStore>().0.clone();
        store.update(cx, |store, cx| store.resort(cx));
        self.persist_config_and_sync(false, false, false, cx);
        self.set_info(format!("Library sort: {}", order.label()), cx);
    }
}
