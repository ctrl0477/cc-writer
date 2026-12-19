use super::*;
use crate::config::{AppConfig, AppState};
use crate::vim::ex::{ExCommand, parse_ex_command};
use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind};
use notify::{Event, EventKind};
use std::collections::HashSet;
use std::fs;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ccw_{prefix}_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn vault_registry_register_create_remove_and_resolve() {
    let dir1 = TempDirGuard::new("reg1");
    let dir2_parent = TempDirGuard::new("reg2");
    let dir2 = dir2_parent.path().join("Writing");

    let mut cfg = AppConfig::default();
    let mut state = AppState::default();

    let v1 = register_vault(&mut cfg, "Notes".into(), dir1.path().to_path_buf()).unwrap();
    assert_eq!(cfg.default_vault.as_deref(), Some("Notes"));
    assert_eq!(resolve_active_vault(&cfg, &state).unwrap().name, "Notes");

    // Duplicate name or path rejected.
    assert!(matches!(
        register_vault(&mut cfg, "notes".into(), dir1.path().to_path_buf()),
        Err(VaultError::VaultAlreadyRegistered(_))
    ));

    let v2 = create_vault(&mut cfg, "Writing".into(), dir2.clone()).unwrap();
    assert!(v2.path.join(".ccwriter").is_dir());

    state.active_vault = Some("Writing".into());
    assert_eq!(resolve_active_vault(&cfg, &state).unwrap().name, "Writing");

    set_default_vault(&mut cfg, "Writing").unwrap();
    assert_eq!(cfg.default_vault.as_deref(), Some("Writing"));

    // Removing a vault is strictly non-destructive on disk.
    remove_vault(&mut cfg, &mut state, "Writing").unwrap();
    assert!(dir2.is_dir());
    assert_eq!(cfg.vaults.len(), 1);
    assert_eq!(cfg.default_vault.as_deref(), Some("Notes"));
    assert_eq!(state.active_vault.as_deref(), Some("Notes"));

    // `find_vault_containing_path` matches nested notes.
    let nested = v1.path.join("sub/hello.md");
    assert_eq!(
        find_vault_containing_path(&cfg, &nested).unwrap().name,
        "Notes"
    );
    assert_eq!(
        unique_vault_name_for_path(&cfg, Path::new("/tmp/Notes")),
        "Notes 2"
    );
}

#[test]
fn vault_tree_ignores_hidden_and_non_markdown_and_sorts_predictably() {
    let dir = TempDirGuard::new("tree");
    let vault = Vault::new(dir.path());
    vault.ensure_metadata_dir().unwrap();
    fs::write(vault.ccwriter_dir().join("secret.md"), "hidden").unwrap();
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    fs::write(dir.path().join(".git/README.md"), "hidden").unwrap();
    fs::write(dir.path().join(".DS_Store"), "junk").unwrap();
    fs::write(dir.path().join("image.png"), "binary").unwrap();
    fs::write(dir.path().join("README.txt"), "not indexed").unwrap();

    vault.create_folder("", "Beta").unwrap();
    vault.create_folder("", "alpha").unwrap();
    vault.create_folder("alpha", "empty_sub").unwrap();
    vault.create_note("", "zeta", "# Z").unwrap();
    vault.create_note("", "Apple.MD", "# A").unwrap();
    vault.create_note("alpha", "chapter1", "# C1").unwrap();

    let tree = vault.scan_tree().unwrap();
    let top_names: Vec<&str> = tree.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        top_names,
        vec!["alpha", "Beta", "Apple.MD", "image.png", "zeta.md"]
    );

    // Image assets are listed in the tree but never enter the note index.
    let all_rels: Vec<&str> = tree.all_notes.iter().map(|n| n.rel_path.as_str()).collect();
    assert_eq!(all_rels, vec!["alpha/chapter1.md", "Apple.MD", "zeta.md"]);

    // Flatten with collapsed dirs shows only top-level rows.
    let mut expanded = HashSet::new();
    let collapsed_rows = tree.flatten_visible(&expanded);
    assert_eq!(collapsed_rows.len(), 5);
    let image_row = collapsed_rows
        .iter()
        .find(|r| r.rel_path == "image.png")
        .unwrap();
    assert!(image_row.is_asset && !image_row.is_folder);

    // Expanding `alpha` reveals `empty_sub` and `chapter1.md`.
    expanded.insert("alpha".to_string());
    let expanded_rows = tree.flatten_visible(&expanded);
    let row_paths: Vec<(&str, usize)> = expanded_rows
        .iter()
        .map(|r| (r.rel_path.as_str(), r.depth))
        .collect();
    assert_eq!(
        row_paths,
        vec![
            ("alpha", 0),
            ("alpha/empty_sub", 1),
            ("alpha/chapter1.md", 1),
            ("Beta", 0),
            ("Apple.MD", 0),
            ("image.png", 0),
            ("zeta.md", 0),
        ]
    );
    assert_eq!(
        VaultTree::ancestor_dirs("alpha/sub/note.md"),
        vec!["alpha/sub".to_string(), "alpha".to_string()]
    );
}

#[test]
fn vault_crud_and_doc_key_migration_across_renames_and_moves() {
    let dir = TempDirGuard::new("crud");
    let vault = Vault::new(dir.path());

    vault.create_folder("", "drafts").unwrap();
    vault.create_folder("", "published").unwrap();
    let note_path = vault.create_note("drafts", "intro", "# Intro").unwrap();
    assert!(note_path.ends_with("drafts/intro.md"));
    assert_eq!(
        vault.rel_path_of(&note_path).as_deref(),
        Some("drafts/intro.md")
    );

    // Mint a persistent doc-key.
    let key1 = vault.get_or_create_doc_key("drafts/intro.md").unwrap();
    assert_eq!(
        vault.get_or_create_doc_key("drafts/intro.md").unwrap(),
        key1
    );

    // Rename note (auto-preserving `.md`) migrates doc-key.
    let renamed = vault.rename_entry("drafts/intro.md", "prologue").unwrap();
    assert!(renamed.ends_with("drafts/prologue.md"));
    assert_eq!(vault.doc_key_for_path("drafts/intro.md").unwrap(), None);
    assert_eq!(
        vault
            .doc_key_for_path("drafts/prologue.md")
            .unwrap()
            .as_deref(),
        Some(key1.as_str())
    );

    // Case-only rename on APFS works cleanly and preserves doc-key.
    let case_renamed = vault
        .rename_entry("drafts/prologue.md", "Prologue")
        .unwrap();
    assert!(case_renamed.ends_with("drafts/Prologue.md"));
    assert_eq!(
        vault
            .doc_key_for_path("drafts/Prologue.md")
            .unwrap()
            .as_deref(),
        Some(key1.as_str())
    );

    // Rename parent folder migrates all descendant doc-keys.
    vault.rename_entry("drafts", "chapters").unwrap();
    assert_eq!(
        vault
            .doc_key_for_path("chapters/Prologue.md")
            .unwrap()
            .as_deref(),
        Some(key1.as_str())
    );

    // Move note into another folder migrates doc-key.
    vault
        .move_entry("chapters/Prologue.md", "published")
        .unwrap();
    assert_eq!(
        vault
            .doc_key_for_path("published/Prologue.md")
            .unwrap()
            .as_deref(),
        Some(key1.as_str())
    );

    // Move folder into itself or descendant is rejected.
    vault.create_folder("chapters", "nested").unwrap();
    assert!(matches!(
        vault.move_entry("chapters", "chapters"),
        Err(VaultError::MoveIntoSelf)
    ));
    assert!(matches!(
        vault.move_entry("chapters", "chapters/nested"),
        Err(VaultError::MoveIntoSelf)
    ));

    // Path traversal and hidden names are rejected.
    assert!(matches!(
        vault.create_note("", "../escape", ""),
        Err(VaultError::InvalidName(_))
    ));
    assert!(matches!(
        vault.create_note("", ".hidden", ""),
        Err(VaultError::InvalidName(_))
    ));
    assert!(matches!(
        vault.create_note("published", "Prologue", ""),
        Err(VaultError::AlreadyExists(_))
    ));
}

#[test]
fn fuzzy_file_finder_ranks_path_matches_and_reports_indices() {
    let notes = vec![
        NoteEntry {
            rel_path: "journal/2026-12-09.md".into(),
            display_name: "2026-12-09".into(),
            abs_path: PathBuf::from("/vault/journal/2026-12-09.md"),
        },
        NoteEntry {
            rel_path: "essays/on-focus-mode.md".into(),
            display_name: "on-focus-mode".into(),
            abs_path: PathBuf::from("/vault/essays/on-focus-mode.md"),
        },
        NoteEntry {
            rel_path: "essays/rust-gpui-notes.md".into(),
            display_name: "rust-gpui-notes".into(),
            abs_path: PathBuf::from("/vault/essays/rust-gpui-notes.md"),
        },
    ];

    let mut finder = FuzzyFileFinder::new();
    let all = finder.search(&notes, "");
    assert_eq!(all.len(), 3);

    let matches = finder.search(&notes, "efocus");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].rel_path, "essays/on-focus-mode.md");
    assert!(!matches[0].match_indices.is_empty());

    let none = finder.search(&notes, "zzzznonexistent");
    assert!(none.is_empty());
}

#[test]
fn watcher_filter_ignores_ccwriter_dotfolders_and_temp_files() {
    let root = Path::new("/tmp/my-vault");
    assert!(is_ignored_vault_path(
        root,
        Path::new("/tmp/my-vault/.ccwriter/vault.toml")
    ));
    assert!(is_ignored_vault_path(
        root,
        Path::new("/tmp/my-vault/.git/HEAD")
    ));
    assert!(is_ignored_vault_path(
        root,
        Path::new("/tmp/my-vault/.intro.md.1234.ccwtmp")
    ));
    assert!(!is_ignored_vault_path(
        root,
        Path::new("/tmp/my-vault/chapters/intro.md")
    ));

    let ignored_event = Event {
        kind: EventKind::Modify(ModifyKind::Data(DataChange::Content)),
        paths: vec![PathBuf::from("/tmp/my-vault/.ccwriter/comments/abc.toml")],
        attrs: Default::default(),
    };
    assert!(classify_notify_event(root, &ignored_event).is_empty());

    let md_modify = Event {
        kind: EventKind::Modify(ModifyKind::Data(DataChange::Content)),
        paths: vec![PathBuf::from("/tmp/my-vault/note.md")],
        attrs: Default::default(),
    };
    assert_eq!(
        classify_notify_event(root, &md_modify),
        vec![VaultWatchEvent::FileModified(PathBuf::from(
            "/tmp/my-vault/note.md"
        ))]
    );

    let md_create = Event {
        kind: EventKind::Create(CreateKind::File),
        paths: vec![PathBuf::from("/tmp/my-vault/new.md")],
        attrs: Default::default(),
    };
    assert_eq!(
        classify_notify_event(root, &md_create),
        vec![
            VaultWatchEvent::TreeChanged,
            VaultWatchEvent::FileModified(PathBuf::from("/tmp/my-vault/new.md")),
        ]
    );

    let md_remove = Event {
        kind: EventKind::Remove(RemoveKind::File),
        paths: vec![PathBuf::from("/tmp/my-vault/old.md")],
        attrs: Default::default(),
    };
    assert_eq!(
        classify_notify_event(root, &md_remove),
        vec![
            VaultWatchEvent::TreeChanged,
            VaultWatchEvent::FileRemoved(PathBuf::from("/tmp/my-vault/old.md")),
        ]
    );
}

#[test]
fn watcher_closes_async_receiver_cleanly_on_drop() {
    let dir = TempDirGuard::new("watch_drop");
    let (watcher, rx) = VaultWatcher::start(dir.path()).unwrap();
    drop(watcher);

    // Poll with a no-op waker: once the sender is dropped, every poll resolves
    // immediately. Events FSEvents delivered before the drop (such as the temp
    // dir's own creation) are still queued and come out first, then `None`.
    fn noop_clone(_: *const ()) -> RawWaker {
        RawWaker::new(std::ptr::null(), &VTABLE)
    }
    fn noop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(noop_clone, noop, noop, noop);
    #[allow(unsafe_code)]
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut drained = 0;
    loop {
        let mut fut = std::pin::pin!(rx.recv());
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(None) => break,
            Poll::Ready(Some(_)) => {
                drained += 1;
                assert!(drained < 1000, "receiver never reported closed after drop");
            }
            Poll::Pending => panic!("receiver is pending after its watcher was dropped"),
        }
    }
}

#[test]
fn pinned_pane_stays_open_during_library_drag() {
    let mut pane = PaneController::new(PaneSide::Left, DEFAULT_PANE_WIDTH_PX);
    pane.apply(PaneEvent::OpenByCommand);
    pane.apply(PaneEvent::PointerEnteredPane);

    // A GPUI drag reports hover as left; the held lock must keep the pane open.
    pane.set_interaction_lock(true);
    assert_eq!(pane.apply(PaneEvent::PointerLeftPane), PaneEffect::None);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(pane.is_visible());

    // Drag ends with the pointer outside the pane: auto-hide resumes.
    assert_eq!(pane.set_interaction_lock(false), PaneEffect::ScheduleHide);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(!pane.is_visible());
}

#[test]
fn pane_state_machine_matches_spec_transitions() {
    let mut pane = PaneController::new(PaneSide::Left, DEFAULT_PANE_WIDTH_PX);
    assert!(!pane.is_visible());
    assert!(!pane.pointer_inside());
    assert_eq!(pane.visibility, PaneVisibility::Hidden);

    // 1. Edge-Hover Open → Leave → Re-enter cancels hide → Leave → Timer hides.
    assert_eq!(
        pane.apply(PaneEvent::PointerEnteredHotZone),
        PaneEffect::CancelHide
    );
    assert!(pane.is_visible());
    assert!(pane.pointer_inside());
    assert_eq!(
        pane.visibility,
        PaneVisibility::EdgeHoverOpen {
            pointer_inside: true
        }
    );

    assert_eq!(
        pane.apply(PaneEvent::PointerLeftPane),
        PaneEffect::ScheduleHide
    );
    assert!(pane.is_visible());
    assert!(!pane.pointer_inside());

    // Re-entering before debounce timer fires cancels auto-hide.
    assert_eq!(
        pane.apply(PaneEvent::PointerEnteredPane),
        PaneEffect::CancelHide
    );
    assert!(pane.pointer_inside());
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(pane.is_visible());

    // Leaving and letting debounce elapse returns to Hidden.
    assert_eq!(
        pane.apply(PaneEvent::PointerLeftPane),
        PaneEffect::ScheduleHide
    );
    assert!(!pane.pointer_inside());
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(!pane.is_visible());

    // 2. Command-Pinned Open stays open while user never hovers the pane.
    assert_eq!(
        pane.apply(PaneEvent::ToggleByCommand),
        PaneEffect::CancelHide
    );
    assert!(!pane.pointer_inside());
    assert_eq!(
        pane.visibility,
        PaneVisibility::CommandPinned {
            pointer_entered: false,
            pointer_inside: false,
        }
    );
    assert_eq!(pane.apply(PaneEvent::PointerLeftPane), PaneEffect::None);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(pane.is_visible());

    // Re-running command closes it explicitly.
    assert_eq!(
        pane.apply(PaneEvent::ToggleByCommand),
        PaneEffect::CancelHide
    );
    assert!(!pane.is_visible());

    // 3. Command-Pinned Open → cursor enters pane → cursor leaves → auto-hides!
    pane.apply(PaneEvent::ToggleByCommand);
    assert_eq!(
        pane.apply(PaneEvent::PointerEnteredPane),
        PaneEffect::CancelHide
    );
    assert_eq!(
        pane.visibility,
        PaneVisibility::CommandPinned {
            pointer_entered: true,
            pointer_inside: true,
        }
    );
    assert_eq!(
        pane.apply(PaneEvent::PointerLeftPane),
        PaneEffect::ScheduleHide
    );
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(!pane.is_visible());

    // 4. Resize drag and interaction lock suppress auto-hide until released.
    pane.apply(PaneEvent::PointerEnteredHotZone);
    pane.apply(PaneEvent::ResizeStart);
    assert_eq!(pane.apply(PaneEvent::PointerLeftPane), PaneEffect::None);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(pane.is_visible());
    assert_eq!(pane.apply(PaneEvent::ResizeEnd), PaneEffect::ScheduleHide);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(!pane.is_visible());

    pane.apply(PaneEvent::PointerEnteredHotZone);
    pane.set_interaction_lock(true);
    assert_eq!(pane.apply(PaneEvent::PointerLeftPane), PaneEffect::None);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(pane.is_visible());
    assert_eq!(pane.set_interaction_lock(false), PaneEffect::ScheduleHide);
    pane.apply(PaneEvent::HideTimerElapsed);
    assert!(!pane.is_visible());

    // 5. Width clamping & RightTab cycling.
    pane.set_width(999.0, Some(1000.0));
    assert_eq!(pane.width_px, 450.0);
    pane.set_width(50.0, Some(1000.0));
    assert_eq!(pane.width_px, MIN_PANE_WIDTH_PX);
    assert_eq!(RightTab::Proof.next(), RightTab::Comments);
    assert_eq!(RightTab::Proof.prev(), RightTab::Stats);
}

#[test]
fn reload_ex_commands_parse() {
    assert_eq!(parse_ex_command("e!"), Ok(ExCommand::Reload));
    assert_eq!(parse_ex_command("edit!"), Ok(ExCommand::Reload));
    assert_eq!(parse_ex_command("reload"), Ok(ExCommand::Reload));
}

#[test]
fn onboarding_note_is_created_on_demand_without_overwriting_existing() {
    let new_vault_parent = TempDirGuard::new("new_vault_parent");
    let new_vault_dir = new_vault_parent.path().join("Journal");

    let mut cfg = AppConfig::default();

    // Creating a new vault must NOT auto-create Onboarding.md.
    let created = create_vault(&mut cfg, "Journal".into(), new_vault_dir).unwrap();
    let onboarding_path = created.path.join(ONBOARDING_NOTE_FILENAME);
    assert!(!onboarding_path.exists());

    // Invoking ensure_onboarding_note creates Onboarding.md on demand.
    let vault = Vault::new(&created.path);
    let (path, was_created) = vault.ensure_onboarding_note().unwrap();
    assert!(was_created);
    assert_eq!(path, onboarding_path);
    assert_eq!(
        fs::read_to_string(&onboarding_path).unwrap(),
        ONBOARDING_NOTE_CONTENT
    );

    // Calling ensure_onboarding_note again must not overwrite an existing Onboarding.md.
    fs::write(&onboarding_path, "# Custom Onboarding\n").unwrap();
    let (path_again, was_created_again) = vault.ensure_onboarding_note().unwrap();
    assert!(!was_created_again);
    assert_eq!(path_again, onboarding_path);
    assert_eq!(
        fs::read_to_string(&onboarding_path).unwrap(),
        "# Custom Onboarding\n"
    );
}

#[test]
fn onboarding_note_contains_required_sections_and_all_markdown_features() {
    use crate::markdown::{LineKind, MarkdownDocument, StyleFlags};

    // Verify all three required top-level sections and feature entries.
    assert!(ONBOARDING_NOTE_CONTENT.contains("## About CC Writer"));
    assert!(ONBOARDING_NOTE_CONTENT.contains("## CC Writer Features"));
    assert!(ONBOARDING_NOTE_CONTENT.contains("## Markdown Demonstration"));
    for feature in [
        "Vim Design",
        "Multi-Vault Library",
        "Proofing",
        "Comments",
        "Archives",
        "Stats",
        "Quick Switcher",
        "Settings",
    ] {
        assert!(
            ONBOARDING_NOTE_CONTENT.contains(feature),
            "Onboarding note missing feature: {feature}"
        );
    }

    // Parse with the real Markdown engine and confirm every major construct is present.
    let doc = MarkdownDocument::parse(ONBOARDING_NOTE_CONTENT, 0);
    let line_indices = 0..doc.len_lines();

    assert!(doc.frontmatter().is_some(), "expected YAML frontmatter");
    assert!(
        !doc.tables().is_empty(),
        "expected GFM table in Markdown Demonstration"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| doc.code_block_at_line(i).is_some()),
        "expected fenced code block in Markdown Demonstration"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| doc.line_meta(i).kind == LineKind::HorizontalRule),
        "expected horizontal rule"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| matches!(doc.line_meta(i).kind, LineKind::AtxHeading { level: 1, .. })),
        "expected H1 heading"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| matches!(doc.line_meta(i).kind, LineKind::AtxHeading { level: 4, .. })),
        "expected H4 heading"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| doc.task_checkbox_on_line(i).is_some()),
        "expected task list checkboxes"
    );
    assert!(
        line_indices
            .clone()
            .any(|i| !doc.links_on_line(i).is_empty()),
        "expected links"
    );

    let all_flags = line_indices
        .flat_map(|i| doc.line_runs(i).iter())
        .fold(StyleFlags::NONE, |acc, r| acc | r.flags);
    for (label, flag) in [
        ("BOLD", StyleFlags::BOLD),
        ("ITALIC", StyleFlags::ITALIC),
        ("STRIKETHROUGH", StyleFlags::STRIKETHROUGH),
        ("INLINE_CODE", StyleFlags::INLINE_CODE),
        ("BLOCKQUOTE", StyleFlags::BLOCKQUOTE),
        ("LINK_TEXT", StyleFlags::LINK_TEXT),
        ("AUTOLINK", StyleFlags::AUTOLINK),
        ("LIST_MARKER", StyleFlags::LIST_MARKER),
        ("TASK_CHECKED", StyleFlags::TASK_CHECKED),
        ("TABLE_BORDER", StyleFlags::TABLE_BORDER),
        ("FRONTMATTER", StyleFlags::FRONTMATTER),
    ] {
        assert!(
            all_flags.contains(flag),
            "Onboarding note missing styled construct: {label}"
        );
    }
}

#[test]
fn resolve_relative_vault_target_supports_current_dir_subpaths_and_root_prefix() {
    assert_eq!(
        resolve_relative_vault_target("", "note").unwrap(),
        ("".to_string(), "note".to_string())
    );
    assert_eq!(
        resolve_relative_vault_target("projects/alpha", "sub").unwrap(),
        ("projects/alpha".to_string(), "sub".to_string())
    );
    assert_eq!(
        resolve_relative_vault_target("projects/alpha", "drafts/chapter 1").unwrap(),
        ("projects/alpha/drafts".to_string(), "chapter 1".to_string())
    );
    assert_eq!(
        resolve_relative_vault_target("projects/alpha", "/inbox/idea").unwrap(),
        ("inbox".to_string(), "idea".to_string())
    );
    assert_eq!(
        resolve_relative_vault_target("projects/alpha", "/root-folder/").unwrap(),
        ("".to_string(), "root-folder".to_string())
    );

    assert!(resolve_relative_vault_target("projects", "").is_err());
    assert!(resolve_relative_vault_target("projects", "../escape").is_err());
    assert!(resolve_relative_vault_target("projects", ".hidden").is_err());
    assert!(resolve_relative_vault_target("projects", "a//b").is_err());
    assert!(resolve_relative_vault_target("projects", "bad\\name").is_err());
}

#[test]
fn resolve_existing_target_finds_notes_with_or_without_md_and_folders() {
    let tmp = TempDirGuard::new("resolve_target");
    let vault = Vault::new(tmp.path());
    vault.create_folder("", "projects").unwrap();
    vault.create_folder("projects", "sub").unwrap();
    vault.create_note("projects", "readme", "# Hi").unwrap();

    assert_eq!(
        vault.resolve_existing_target("projects", "readme").unwrap(),
        "projects/readme.md"
    );
    assert_eq!(
        vault
            .resolve_existing_target("projects", "readme.md")
            .unwrap(),
        "projects/readme.md"
    );
    assert_eq!(
        vault.resolve_existing_target("projects", "sub").unwrap(),
        "projects/sub"
    );
    assert_eq!(
        vault
            .resolve_existing_target("projects/sub", "/projects/readme")
            .unwrap(),
        "projects/readme.md"
    );
    assert!(
        vault
            .resolve_existing_target("projects", "missing")
            .is_err()
    );
}

#[test]
fn vault_tree_sorts_folders_subfolders_and_notes_by_recency_and_migrates_metadata() {
    let dir = TempDirGuard::new("recency");
    let vault = Vault::new(dir.path());

    vault.create_folder("", "alpha").unwrap();
    vault.create_folder("", "beta").unwrap();
    vault.create_folder("alpha", "sub_a").unwrap();
    vault.create_folder("alpha", "sub_b").unwrap();
    vault.create_note("alpha/sub_b", "one", "# 1").unwrap();
    vault.create_note("alpha/sub_b", "two", "# 2").unwrap();
    vault.create_note("beta", "doc", "# B").unwrap();
    vault.create_note("", "first", "# F").unwrap();
    vault.create_note("", "second", "# S").unwrap();

    // Initially alphabetical (folders before notes).
    let tree = vault.scan_tree().unwrap();
    let top_names: Vec<&str> = tree.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(top_names, vec!["alpha", "beta", "first.md", "second.md"]);

    // Opening `second.md` and `beta/doc.md` promotes `beta` above `alpha` and `second.md` above `first.md`.
    vault.record_last_opened("second.md", 100).unwrap();
    vault.record_last_opened("beta/doc.md", 200).unwrap();
    let tree = vault.scan_tree().unwrap();
    let top_names: Vec<&str> = tree.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(top_names, vec!["beta", "alpha", "second.md", "first.md"]);

    // Opening nested `alpha/sub_b/two.md` bubbles recency up to `alpha/sub_b` and `alpha`.
    vault.record_last_opened("alpha/sub_b/two.md", 300).unwrap();
    let tree = vault.scan_tree().unwrap();
    let top_names: Vec<&str> = tree.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(top_names, vec!["alpha", "beta", "second.md", "first.md"]);
    let alpha_subs: Vec<&str> = tree.nodes[0]
        .children()
        .iter()
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(alpha_subs, vec!["sub_b", "sub_a"]);
    let sub_b_notes: Vec<&str> = tree.nodes[0].children()[0]
        .children()
        .iter()
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(sub_b_notes, vec!["two.md", "one.md"]);

    // Explicitly opening folder `beta` promotes it above `alpha`.
    vault.record_last_opened("beta", 400).unwrap();
    let tree = vault.scan_tree().unwrap();
    assert_eq!(tree.nodes[0].name, "beta");

    // Renaming a folder migrates `last_opened` entries for the folder and descendants.
    vault.rename_entry("alpha", "gamma").unwrap();
    let meta = vault.load_metadata().unwrap();
    assert_eq!(meta.last_opened.get("gamma/sub_b/two.md"), Some(&300));
    assert!(!meta.last_opened.contains_key("alpha/sub_b/two.md"));
}

#[test]
fn library_sort_order_applies_alphabetical_modes_at_every_level() {
    use crate::config::LibrarySortOrder;

    let dir = TempDirGuard::new("library_sort_order");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "beta").unwrap();
    vault.create_folder("", "Alpha").unwrap();
    vault.create_folder("beta", "delta").unwrap();
    vault.create_folder("beta", "Charlie").unwrap();
    vault.create_note("beta", "zz", "# Z").unwrap();
    vault.create_note("beta", "aa", "# A").unwrap();
    vault.create_note("", "Zed", "# Z").unwrap();
    vault.create_note("", "mango", "# M").unwrap();
    vault.create_note("", "apple", "# A").unwrap();
    // `intro-2` sorts before `intro.md` by raw filename, but after `intro` by display name.
    vault.create_note("", "intro", "# I").unwrap();
    vault.create_note("", "intro-2", "# I2").unwrap();

    let top = |order| -> Vec<String> {
        vault
            .scan_tree_sorted(order)
            .unwrap()
            .nodes
            .iter()
            .map(|n| n.name.clone())
            .collect()
    };

    // A → Z: folders first, then notes by display name (case-insensitive).
    assert_eq!(
        top(LibrarySortOrder::Alphabetical),
        vec![
            "Alpha",
            "beta",
            "apple.md",
            "intro.md",
            "intro-2.md",
            "mango.md",
            "Zed.md"
        ]
    );

    // Z → A: folders still first, notes reversed.
    assert_eq!(
        top(LibrarySortOrder::AlphabeticalDescending),
        vec![
            "beta",
            "Alpha",
            "Zed.md",
            "mango.md",
            "intro-2.md",
            "intro.md",
            "apple.md"
        ]
    );

    // Subfolders and their notes follow the same order.
    let tree = vault
        .scan_tree_sorted(LibrarySortOrder::AlphabeticalDescending)
        .unwrap();
    let beta_kids: Vec<&str> = tree.nodes[0]
        .children()
        .iter()
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(beta_kids, vec!["delta", "Charlie", "zz.md", "aa.md"]);

    // Recently Opened (default) still promotes recent items above alphabetical order.
    vault.record_last_opened("apple.md", 500).unwrap();
    let recent = top(LibrarySortOrder::RecentlyOpened);
    // Folders still lead; among notes the recently opened one moves to the top.
    assert_eq!(&recent[..2], &["Alpha", "beta"]);
    assert_eq!(recent[2], "apple.md");
    assert_eq!(vault.scan_tree().unwrap().nodes[2].name, "apple.md");

    // Switching back to alphabetical ignores recency entirely.
    assert_eq!(top(LibrarySortOrder::Alphabetical)[2], "apple.md");
}

#[test]
fn image_assets_are_listed_in_folders_and_rename_keeps_extension() {
    let dir = TempDirGuard::new("assets");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "figs").unwrap();
    fs::write(
        dir.path().join("figs/Diagram.PNG"),
        [0x89, 0x50, 0x4e, 0x47],
    )
    .unwrap();
    fs::write(dir.path().join("figs/logo.svg"), "<svg/>").unwrap();
    vault.create_note("figs", "caption", "# Caption").unwrap();

    let tree = vault.scan_tree().unwrap();
    assert!(tree.all_notes.iter().all(|n| n.rel_path.ends_with(".md")));
    let folder = &tree.nodes[0];
    let kids: Vec<(&str, bool)> = folder
        .children()
        .iter()
        .map(|c| (c.name.as_str(), c.is_asset()))
        .collect();
    assert_eq!(
        kids,
        vec![
            ("caption.md", false),
            ("Diagram.PNG", true),
            ("logo.svg", true)
        ]
    );

    // Renaming an asset without an extension (or with trailing dot) keeps its image type.
    let renamed = vault.rename_entry("figs/Diagram.PNG", "chart.").unwrap();
    assert!(renamed.ends_with("figs/chart.PNG"));
    assert!(renamed.is_file());
    // A new image extension is accepted as-is.
    let renamed = vault.rename_entry("figs/chart.PNG", "chart2.jpg").unwrap();
    assert!(renamed.ends_with("figs/chart2.jpg"));
    // Notes still get `.md` appended.
    let note = vault.rename_entry("figs/caption.md", "subtitle").unwrap();
    assert!(note.ends_with("figs/subtitle.md"));
}

#[test]
fn move_destination_validation_rejects_self_descendant_and_noop_drops() {
    // Folder into itself or a descendant (including case-insensitive APFS equivalents).
    assert!(!is_valid_move_destination("chapters", "chapters"));
    assert!(!is_valid_move_destination("Chapters", "chapters/nested"));
    assert!(!is_valid_move_destination("a/b", "a/b/c/d"));
    // Already inside that folder (no-op).
    assert!(!is_valid_move_destination("chapters/intro.md", "chapters"));
    assert!(!is_valid_move_destination("Chapters/intro.md", "chapters"));
    assert!(!is_valid_move_destination("top.md", ""));
    // Sibling-prefixed names are not descendants.
    assert!(is_valid_move_destination("chap", "chapters"));
    assert!(is_valid_move_destination("chapters/intro.md", "published"));
    assert!(is_valid_move_destination("chapters/intro.md", ""));
    assert!(!is_valid_move_destination("chapters", "")); // already at root
    assert!(is_valid_move_destination("chapters/nested", ""));
    assert!(is_valid_move_destination("figs/logo.png", "chapters"));
    // Empty source never moves.
    assert!(!is_valid_move_destination("", "chapters"));
}

#[test]
fn moving_folders_and_notes_carries_comments_archives_and_recency_without_rewriting_sidecars() {
    let dir = TempDirGuard::new("move_sidecars");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "book").unwrap();
    vault.create_folder("book", "part one").unwrap();
    vault
        .create_note("book/part one", "intro", "# Intro")
        .unwrap();
    vault.create_folder("", "archive").unwrap();

    let key = vault
        .get_or_create_doc_key("book/part one/intro.md")
        .unwrap();
    let comments = comment_sidecar_path(&vault, &key);
    fs::create_dir_all(comments.parent().unwrap()).unwrap();
    fs::write(&comments, "version = 1\n# keep me\n").unwrap();
    let snapshot_dir = doc_snapshots_dir(&vault, &key);
    fs::create_dir_all(&snapshot_dir).unwrap();
    fs::write(snapshot_dir.join("snap.md"), "snapshot body").unwrap();
    vault
        .record_last_opened("book/part one/intro.md", 42)
        .unwrap();

    // Move the whole folder that contains the note.
    vault.move_entry("book", "archive").unwrap();
    assert!(!dir.path().join("book").exists());
    assert_eq!(
        vault
            .doc_key_for_path("archive/book/part one/intro.md")
            .unwrap()
            .as_deref(),
        Some(key.as_str())
    );
    // Sidecar bytes are untouched and still addressed by the same key.
    assert_eq!(
        fs::read_to_string(&comments).unwrap(),
        "version = 1\n# keep me\n"
    );
    assert_eq!(
        fs::read_to_string(doc_snapshots_dir(&vault, &key).join("snap.md")).unwrap(),
        "snapshot body"
    );
    let meta = vault.load_metadata().unwrap();
    assert_eq!(
        meta.last_opened.get("archive/book/part one/intro.md"),
        Some(&42)
    );
    assert!(!meta.last_opened.contains_key("book/part one/intro.md"));

    // Move the note itself to the root; key follows and nothing is orphaned.
    vault
        .move_entry("archive/book/part one/intro.md", "")
        .unwrap();
    assert_eq!(
        vault.doc_key_for_path("intro.md").unwrap().as_deref(),
        Some(key.as_str())
    );
    assert!(
        vault
            .doc_key_for_path("archive/book/part one/intro.md")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fs::read_to_string(&comments).unwrap(),
        "version = 1\n# keep me\n"
    );
}

#[test]
fn move_refuses_destination_with_leftover_sidecar_data_and_changes_nothing() {
    let dir = TempDirGuard::new("move_conflict");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "dest").unwrap();
    vault.create_note("", "draft", "# Draft").unwrap();

    // A stale key for `dest/draft.md` (file deleted outside the app) still owns comments.
    let stale_key = vault.get_or_create_doc_key("dest/draft.md").unwrap();
    let stale_comments = comment_sidecar_path(&vault, &stale_key);
    fs::create_dir_all(stale_comments.parent().unwrap()).unwrap();
    fs::write(&stale_comments, "precious").unwrap();

    let moving_key = vault.get_or_create_doc_key("draft.md").unwrap();

    let err = vault.move_entry("draft.md", "dest").unwrap_err();
    assert!(matches!(err, VaultError::MetadataConflict(ref p) if p == "dest/draft.md"));
    // Nothing moved and no metadata changed.
    assert!(dir.path().join("draft.md").exists());
    assert!(!dir.path().join("dest/draft.md").exists());
    assert_eq!(
        vault.doc_key_for_path("draft.md").unwrap().as_deref(),
        Some(moving_key.as_str())
    );
    assert_eq!(fs::read_to_string(&stale_comments).unwrap(), "precious");

    // Same guard protects renames onto a path with leftover sidecar data.
    let rename_key = vault.get_or_create_doc_key("ghost.md").unwrap();
    let ghost_comments = comment_sidecar_path(&vault, &rename_key);
    fs::create_dir_all(ghost_comments.parent().unwrap()).unwrap();
    fs::write(&ghost_comments, "keep").unwrap();
    let err = vault.rename_entry("draft.md", "ghost").unwrap_err();
    assert!(matches!(err, VaultError::MetadataConflict(ref p) if p == "ghost.md"));
    assert!(dir.path().join("draft.md").exists());
    assert!(!dir.path().join("ghost.md").exists());
    assert_eq!(fs::read_to_string(&ghost_comments).unwrap(), "keep");
}

#[test]
fn move_replaces_stale_doc_key_that_has_no_sidecar_data() {
    let dir = TempDirGuard::new("move_stale");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "dest").unwrap();
    vault.create_note("", "draft", "# Draft").unwrap();
    let stale_key = vault.get_or_create_doc_key("dest/draft.md").unwrap();
    // An empty archive directory with no snapshots or snippets must not trigger a false conflict.
    fs::create_dir_all(doc_snapshots_dir(&vault, &stale_key)).unwrap();
    let moving_key = vault.get_or_create_doc_key("draft.md").unwrap();

    vault.move_entry("draft.md", "dest").unwrap();
    assert_eq!(
        vault.doc_key_for_path("dest/draft.md").unwrap().as_deref(),
        Some(moving_key.as_str())
    );
    assert!(vault.doc_key_for_path("draft.md").unwrap().is_none());
}

#[test]
fn move_refuses_orphan_sidecar_conflict_even_when_source_has_no_doc_key_yet() {
    let dir = TempDirGuard::new("move_new_note_conflict");
    let vault = Vault::new(dir.path());
    vault.create_folder("", "dest").unwrap();
    vault.create_note("", "fresh", "# Fresh").unwrap();

    // `fresh.md` has no doc_key yet, but `dest/fresh.md` still owns leftover comments.
    let stale_key = vault.get_or_create_doc_key("dest/fresh.md").unwrap();
    let stale_comments = comment_sidecar_path(&vault, &stale_key);
    fs::create_dir_all(stale_comments.parent().unwrap()).unwrap();
    fs::write(&stale_comments, "do not inherit").unwrap();

    let err = vault.move_entry("fresh.md", "dest").unwrap_err();
    assert!(matches!(err, VaultError::MetadataConflict(ref p) if p == "dest/fresh.md"));
    assert!(dir.path().join("fresh.md").exists());
    assert!(!dir.path().join("dest/fresh.md").exists());

    // Case-insensitive descendant folder move is also refused.
    vault.create_folder("", "Chapters").unwrap();
    vault.create_folder("Chapters", "sub").unwrap();
    let err = vault.move_entry("Chapters", "chapters/sub").unwrap_err();
    assert!(matches!(err, VaultError::MoveIntoSelf));
}
