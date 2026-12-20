#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("CC Writer exclusively targets Apple Silicon macOS (aarch64-apple-darwin).");

mod editor;
mod macos;
mod overlays;
mod panes;
mod settings;
mod ui;
mod vault_store;

use crate::editor::EditorView;
use crate::ui::{AppConfigGlobal, AppPathsGlobal, AppStateGlobal, AppTheme};
use crate::vault_store::{AppVaultStore, VaultStore};
use ccw_core::buffer::{TextBuffer, generate_synthetic_markdown};
use ccw_core::config::{AppConfig, AppPaths, AppState, FocusDimmingMode};
use gpui::{
    AnyWindowHandle, App, Application, AsyncApp, Bounds, KeyBinding, Menu, MenuItem,
    SystemMenuType, TitlebarOptions, WindowBounds, WindowOptions, actions, point, prelude::*, px,
    size,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

actions!(
    cc_writer,
    [
        OpenSettings,
        QuickSwitcher,
        Quit,
        NewNote,
        NewWindow,
        CloseWindow,
        Save,
        ExportDocx,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        CycleFocusMode,
        FocusModeOff,
        FocusModeSentence,
        FocusModeParagraph,
        ToggleRenderMarkdown,
        FormatBold,
        FormatItalic,
        FormatStrikethrough,
        FormatHighlight,
        FormatInlineCode,
        FormatInlineMath,
        FormatLink,
        FormatHeading1,
        FormatHeading2,
        FormatHeading3,
        FormatHeading4,
        FormatHeading5,
        FormatHeading6,
        FormatHeadingClear,
        FormatBlockquote,
        FormatBulletList,
        FormatTaskList,
        FormatTable,
        InsertHorizontalRule,
        InsertCodeBlock,
        InsertCallout,
        InsertTable,
        InsertMathBlock,
        InsertFootnote,
    ]
);

fn set_focus_mode(mode: FocusDimmingMode, cx: &mut App) {
    cx.global_mut::<AppConfigGlobal>().0.editor.focus_dimming = mode;
    let config = cx.global::<AppConfigGlobal>().0.clone();
    let _ = cx.global::<AppPathsGlobal>().0.save_config(&config);
    // Defer window notifications so global action dispatch from inside an active window
    // never attempts a re-entrant `window.update(...)` on the currently borrowed window.
    cx.defer(|cx| {
        for handle in cx.windows() {
            if let Some(editor_window) = handle.downcast::<EditorView>() {
                let _ = editor_window.update(cx, |_view, _window, cx| {
                    cx.notify();
                });
            }
        }
    });
}

/// Broadcast settings/theme/dictionary updates to all open `EditorView` windows
/// except `exclude_window` (which updates itself directly to avoid re-entrant borrows).
pub fn sync_other_editor_windows(
    exclude_window: AnyWindowHandle,
    reproof: bool,
    restats: bool,
    realign_typewriter: bool,
    cx: &mut App,
) {
    for handle in cx.windows() {
        if handle == exclude_window {
            continue;
        }
        if let Some(editor_window) = handle.downcast::<EditorView>() {
            let _ = editor_window.update(cx, |view, _window, cx| {
                view.apply_settings_sync(reproof, restats, realign_typewriter, cx);
            });
        }
    }
}

/// Decode a macOS `file://...` URL (as delivered by `application:openURLs:`) into a local path.
fn parse_file_url(raw: &str) -> Option<PathBuf> {
    let stripped = raw
        .strip_prefix("file://localhost")
        .or_else(|| raw.strip_prefix("file://"))
        .unwrap_or(raw);
    if stripped.is_empty() {
        return None;
    }
    let bytes = stripped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

fn initial_buffer_from_args(state: &AppState) -> TextBuffer {
    // Ignore macOS LaunchServices `-psn_*` process serial number arguments.
    let arg = std::env::args().skip(1).find(|a| !a.starts_with("-psn_"));
    if let Some(arg) = arg {
        if arg == "--benchmark-50k" {
            return TextBuffer::from_str(&generate_synthetic_markdown(50_000));
        }
        let path = PathBuf::from(arg);
        if path.exists()
            && let Ok(buf) = TextBuffer::open_file(&path)
        {
            return buf;
        }
        let mut buf = TextBuffer::new();
        buf.set_path(Some(path));
        return buf;
    }

    if let Some(last_path) = &state.last_open_file
        && last_path.exists()
        && let Ok(buf) = TextBuffer::open_file(last_path)
    {
        return buf;
    }

    TextBuffer::from_str(
        "---\n\
         title: Welcome to CC Writer\n\
         theme: One Dark\n\
         ---\n\n\
         # CC Writer\n\n\
         Begin writing in **pure**, *distraction-free* Markdown. Every syntax marker stays visible in dimmed theme colors while your prose stays sharp and legible.\n\n\
         ## Outdented Headings & Focus Mode\n\n\
         Heading hashes hang cleanly into the left margin so every heading aligns directly with your body prose. Toggle Focus Dimming (`Off` / `Sentence` / `Paragraph`) from the **View** menu or press `Cmd+Shift+F`.\n\n\
         ### Supported Markdown & GFM\n\n\
         > Good prose is like a windowpane. Keep the tools tucked cleanly out of sight until the moment you reach for them.\n\n\
         - [x] **Styled raw Markdown** with *emphasis*, ***bold italic***, and ~~strikethrough~~\n\
         - [x] Inline `code` spans and [clean links](https://ia.net/writer)\n\
         - [x] Full daily-driver **Vim** engine (`i`, `v`/`V`/`Ctrl+V`, `R`, `:`, `/`/`?`, `.`, registers)\n\n\
         ```rust\n\
         fn focus() -> &'static str {\n\
             \"zero chrome, 0px corners, Apple Silicon native\"\n\
         }\n\
         ```\n\n\
         ---\n\n\
         | Feature | Status | Notes |\n\
         | :--- | :---: | ---: |\n\
         | YAML Frontmatter | Active | Excluded from stats & Harper |\n\
         | Outdented `#` | Active | Left-margin aligned |\n\
         | Focus Dimming | Active | `Cmd+Shift+F` cycles modes |\n",
    )
}

fn same_file_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

pub fn open_editor_window(buffer: TextBuffer, cx: &mut App) {
    let state = &cx.global::<AppStateGlobal>().0;
    let existing_count = cx.windows().len();
    let window_size = size(px(state.window_width_px), px(state.window_height_px));
    let bounds = if existing_count == 0 {
        WindowBounds::centered(window_size, cx)
    } else {
        // Offset additional windows slightly so multi-window opening is immediately visible.
        let base = WindowBounds::centered(window_size, cx).get_bounds();
        let cascade = ((existing_count % 6) as f32) * 28.0;
        WindowBounds::Windowed(Bounds::new(
            point(base.origin.x + px(cascade), base.origin.y + px(cascade)),
            window_size,
        ))
    };
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some("CC Writer".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        is_resizable: true,
        is_movable: true,
        is_minimizable: true,
        show: false,
        ..WindowOptions::default()
    };

    let _ = cx.open_window(options, |window, cx| {
        // Hide traffic lights & titlebar separator before the window is ordered front
        // so tiling WMs (yabi/yabai) see a standard resizable AXStandardWindow with zero chrome.
        macos::hide_window_chrome(window);

        let editor = cx.new(|cx| EditorView::new(buffer, window, cx));

        // Flush pending edits & persist window geometry cleanly before the window closes.
        let editor_for_close = editor.clone();
        window.on_window_should_close(cx, move |_window, cx| {
            editor_for_close.update(cx, |view, _| view.flush_save());
            let state = cx.global::<AppStateGlobal>().0.clone();
            let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
            true
        });

        window.activate_window();
        editor
    });
}

/// Open a note in its own window (one document per window). If another window already has
/// this exact file open, activate that existing window instead of opening a duplicate.
pub fn open_path_in_new_window(path: PathBuf, cx: &mut App) {
    for handle in cx.windows() {
        if let Some(editor_window) = handle.downcast::<EditorView>() {
            let matches = editor_window
                .read_with(cx, |view, _| {
                    view.buffer
                        .path()
                        .is_some_and(|open| same_file_path(open, &path))
                })
                .unwrap_or(false);
            if matches {
                let _ = editor_window.update(cx, |view, window, _cx| {
                    window.activate_window();
                    view.focus_handle.focus(window);
                });
                return;
            }
        }
    }

    let buffer = match TextBuffer::open_file(&path) {
        Ok(buf) => buf,
        Err(_) => {
            let mut buf = TextBuffer::new();
            buf.set_path(Some(path.clone()));
            buf
        }
    };

    cx.global_mut::<AppStateGlobal>().0.last_open_file = Some(path);
    let state = cx.global::<AppStateGlobal>().0.clone();
    let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);

    open_editor_window(buffer, cx);
}

fn main() {
    let paths = AppPaths::default_macos().unwrap_or_else(|_| AppPaths::from_root("."));
    let config: AppConfig = paths.load_config().unwrap_or_default();
    let state: AppState = paths.load_state().unwrap_or_default();
    let theme = paths.load_active_theme(&config);
    let initial_buffer = initial_buffer_from_args(&state);

    let app = Application::new();
    let pending_open_paths: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
    let async_app_slot: Rc<RefCell<Option<AsyncApp>>> = Rc::new(RefCell::new(None));

    // Handle macOS Finder "Open With" / double-click `.md` file association (both cold & warm launch).
    {
        let pending_for_urls = pending_open_paths.clone();
        let async_slot_for_urls = async_app_slot.clone();
        app.on_open_urls(move |urls| {
            let paths: Vec<PathBuf> = urls.iter().filter_map(|u| parse_file_url(u)).collect();
            if paths.is_empty() {
                return;
            }
            if let Some(async_cx) = async_slot_for_urls.borrow().clone() {
                let _ = async_cx.update(|cx| {
                    for path in paths {
                        open_path_in_new_window(path, cx);
                    }
                    cx.activate(true);
                });
            } else {
                pending_for_urls.borrow_mut().extend(paths);
            }
        });
    }

    // Clicking the Dock icon re-activates the app (or opens a fresh window if none remain).
    app.on_reopen(|cx| {
        if let Some(win) = cx.windows().into_iter().next() {
            let _ = win.update(cx, |_, window, _| window.activate_window());
        } else {
            open_editor_window(TextBuffer::new(), cx);
        }
        cx.activate(true);
    });

    app.run(move |cx: &mut App| {
        cx.set_global(AppPathsGlobal(paths));
        cx.set_global(AppConfigGlobal(config));
        ui::install_corner_radius_sync(cx);
        cx.set_global(AppStateGlobal(state));
        cx.set_global(AppTheme(theme));
        let vault_store = cx.new(VaultStore::new);
        cx.set_global(AppVaultStore(vault_store));
        cx.activate(true);

        *async_app_slot.borrow_mut() = Some(cx.to_async());

        cx.bind_keys([
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-p", QuickSwitcher, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-n", NewNote, None),
            KeyBinding::new("cmd-shift-n", NewWindow, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-s", Save, None),
            KeyBinding::new("cmd-z", Undo, None),
            KeyBinding::new("cmd-shift-z", Redo, None),
            KeyBinding::new("cmd-x", Cut, None),
            KeyBinding::new("cmd-c", Copy, None),
            KeyBinding::new("cmd-v", Paste, None),
            KeyBinding::new("cmd-a", SelectAll, None),
            KeyBinding::new("cmd-shift-f", CycleFocusMode, None),
            KeyBinding::new("cmd-e", ToggleRenderMarkdown, None),
            KeyBinding::new("cmd-b", FormatBold, None),
            KeyBinding::new("cmd-i", FormatItalic, None),
            KeyBinding::new("cmd-shift-x", FormatStrikethrough, None),
            KeyBinding::new("cmd-shift-h", FormatHighlight, None),
            KeyBinding::new("cmd-`", FormatInlineCode, None),
            KeyBinding::new("cmd-k", FormatLink, None),
            KeyBinding::new("cmd-1", FormatHeading1, None),
            KeyBinding::new("cmd-2", FormatHeading2, None),
            KeyBinding::new("cmd-3", FormatHeading3, None),
            KeyBinding::new("cmd-4", FormatHeading4, None),
            KeyBinding::new("cmd-5", FormatHeading5, None),
            KeyBinding::new("cmd-6", FormatHeading6, None),
            KeyBinding::new("cmd-0", FormatHeadingClear, None),
            KeyBinding::new("cmd-shift-.", FormatBlockquote, None),
            KeyBinding::new("cmd-shift-l", FormatBulletList, None),
            KeyBinding::new("cmd-shift-t", FormatTaskList, None),
            KeyBinding::new("cmd-shift-m", FormatTable, None),
        ]);

        cx.on_action(|_: &Quit, cx| {
            cx.defer(|cx| {
                let mut last_path = None;
                for handle in cx.windows() {
                    if let Some(editor_window) = handle.downcast::<EditorView>() {
                        let _ = editor_window.update(cx, |view, _window, _cx| {
                            view.flush_save();
                            if let Some(p) = view.buffer.path() {
                                last_path = Some(p.to_path_buf());
                            }
                        });
                    }
                }
                let mut state = cx.global::<AppStateGlobal>().0.clone();
                if last_path.is_some() {
                    state.last_open_file = last_path;
                }
                let _ = cx.global::<AppPathsGlobal>().0.save_state(&state);
                cx.quit();
            });
        });
        cx.on_action(|_: &CloseWindow, cx| {
            cx.defer(|cx| {
                if let Some(handle) = cx.active_window() {
                    if let Some(editor_window) = handle.downcast::<EditorView>() {
                        let _ = editor_window.update(cx, |view, window, _cx| {
                            view.flush_save();
                            window.remove_window();
                        });
                    } else {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                }
            });
        });
        cx.on_action(|_: &NewNote, cx| {
            cx.defer(|cx| open_editor_window(TextBuffer::new(), cx));
        });
        cx.on_action(|_: &NewWindow, cx| {
            cx.defer(|cx| open_editor_window(TextBuffer::new(), cx));
        });
        cx.on_action(|_: &QuickSwitcher, cx| {
            cx.defer(|cx| {
                let target = cx
                    .active_window()
                    .and_then(|h| h.downcast::<EditorView>())
                    .or_else(|| {
                        cx.windows()
                            .into_iter()
                            .find_map(|h| h.downcast::<EditorView>())
                    });
                if let Some(editor_window) = target {
                    let _ = editor_window.update(cx, |view, window, cx| {
                        window.activate_window();
                        view.toggle_quick_switcher(window, cx);
                    });
                }
            });
        });
        cx.on_action(|_: &OpenSettings, cx| {
            cx.defer(|cx| {
                let target = cx
                    .active_window()
                    .and_then(|h| h.downcast::<EditorView>())
                    .or_else(|| {
                        cx.windows()
                            .into_iter()
                            .find_map(|h| h.downcast::<EditorView>())
                    });
                if let Some(editor_window) = target {
                    let _ = editor_window.update(cx, |view, window, cx| {
                        window.activate_window();
                        view.toggle_settings(window, cx);
                    });
                }
            });
        });
        cx.on_action(|_: &CycleFocusMode, cx| {
            let next = match cx.global::<AppConfigGlobal>().0.editor.focus_dimming {
                FocusDimmingMode::Off => FocusDimmingMode::Sentence,
                FocusDimmingMode::Sentence => FocusDimmingMode::Paragraph,
                FocusDimmingMode::Paragraph => FocusDimmingMode::Off,
            };
            set_focus_mode(next, cx);
        });
        cx.on_action(|_: &FocusModeOff, cx| {
            set_focus_mode(FocusDimmingMode::Off, cx);
        });
        cx.on_action(|_: &FocusModeSentence, cx| {
            set_focus_mode(FocusDimmingMode::Sentence, cx);
        });
        cx.on_action(|_: &FocusModeParagraph, cx| {
            set_focus_mode(FocusDimmingMode::Paragraph, cx);
        });
        cx.on_action(|_: &ToggleRenderMarkdown, cx| {
            let next = !cx.global::<AppConfigGlobal>().0.editor.render_markdown;
            cx.global_mut::<AppConfigGlobal>().0.editor.render_markdown = next;
            let config = cx.global::<AppConfigGlobal>().0.clone();
            let _ = cx.global::<AppPathsGlobal>().0.save_config(&config);
            cx.defer(move |cx| {
                for handle in cx.windows() {
                    if let Some(editor_window) = handle.downcast::<EditorView>() {
                        let _ = editor_window.update(cx, |view, _window, cx| {
                            view.notify_render_markdown_changed(next, cx);
                        });
                    }
                }
            });
        });

        cx.set_menus(vec![
            Menu {
                name: "CC Writer".into(),
                items: vec![
                    MenuItem::action("Settings…", OpenSettings),
                    MenuItem::separator(),
                    MenuItem::os_submenu("Services", SystemMenuType::Services),
                    MenuItem::separator(),
                    MenuItem::action("Quit CC Writer", Quit),
                ],
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("New Note", NewNote),
                    MenuItem::action("New Window", NewWindow),
                    MenuItem::separator(),
                    MenuItem::action("Quick Switcher…", QuickSwitcher),
                    MenuItem::separator(),
                    MenuItem::action("Save", Save),
                    MenuItem::action("Export to DOCX…", ExportDocx),
                    MenuItem::separator(),
                    MenuItem::action("Close Window", CloseWindow),
                ],
            },
            Menu {
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Undo", Undo),
                    MenuItem::action("Redo", Redo),
                    MenuItem::separator(),
                    MenuItem::action("Cut", Cut),
                    MenuItem::action("Copy", Copy),
                    MenuItem::action("Paste", Paste),
                    MenuItem::separator(),
                    MenuItem::action("Select All", SelectAll),
                ],
            },
            Menu {
                name: "Format".into(),
                items: vec![
                    MenuItem::action("Bold", FormatBold),
                    MenuItem::action("Italic", FormatItalic),
                    MenuItem::action("Strikethrough", FormatStrikethrough),
                    MenuItem::action("Highlight", FormatHighlight),
                    MenuItem::action("Inline Code", FormatInlineCode),
                    MenuItem::action("Inline Math", FormatInlineMath),
                    MenuItem::action("Link", FormatLink),
                    MenuItem::separator(),
                    MenuItem::action("Heading 1", FormatHeading1),
                    MenuItem::action("Heading 2", FormatHeading2),
                    MenuItem::action("Heading 3", FormatHeading3),
                    MenuItem::action("Heading 4", FormatHeading4),
                    MenuItem::action("Heading 5", FormatHeading5),
                    MenuItem::action("Heading 6", FormatHeading6),
                    MenuItem::action("Clear Heading", FormatHeadingClear),
                    MenuItem::separator(),
                    MenuItem::action("Blockquote", FormatBlockquote),
                    MenuItem::action("Bullet List", FormatBulletList),
                    MenuItem::action("Task Checkbox", FormatTaskList),
                    MenuItem::action("Format Table", FormatTable),
                    MenuItem::separator(),
                    MenuItem::action("Insert Horizontal Rule", InsertHorizontalRule),
                    MenuItem::action("Insert Code Block", InsertCodeBlock),
                    MenuItem::action("Insert Callout", InsertCallout),
                    MenuItem::action("Insert Table", InsertTable),
                    MenuItem::action("Insert Math Block", InsertMathBlock),
                    MenuItem::action("Insert Footnote", InsertFootnote),
                ],
            },
            Menu {
                name: "View".into(),
                items: vec![
                    MenuItem::action("Toggle Rendered Markdown", ToggleRenderMarkdown),
                    MenuItem::separator(),
                    MenuItem::action("Cycle Focus Dimming", CycleFocusMode),
                    MenuItem::separator(),
                    MenuItem::action("Focus Dimming: Off", FocusModeOff),
                    MenuItem::action("Focus Dimming: Sentence", FocusModeSentence),
                    MenuItem::action("Focus Dimming: Paragraph", FocusModeParagraph),
                ],
            },
        ]);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let cold_launch_paths: Vec<PathBuf> = std::mem::take(&mut *pending_open_paths.borrow_mut());
        if cold_launch_paths.is_empty() {
            open_editor_window(initial_buffer, cx);
        } else {
            for path in cold_launch_paths {
                open_path_in_new_window(path, cx);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::parse_file_url;
    use std::path::PathBuf;

    #[test]
    fn parse_file_url_decodes_macos_file_urls() {
        assert_eq!(
            parse_file_url("file:///Users/user/My%20Notes/Caf%C3%A9.md"),
            Some(PathBuf::from("/Users/user/My Notes/Café.md"))
        );
        assert_eq!(
            parse_file_url("file://localhost/tmp/draft.md"),
            Some(PathBuf::from("/tmp/draft.md"))
        );
        assert_eq!(parse_file_url(""), None);
    }
}
