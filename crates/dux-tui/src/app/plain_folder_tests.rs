use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dux_core::agent_folders::{MARKER_FILE_NAME, create_agent_folder};
use dux_core::git::FolderRepoStatus;
use dux_core::model::{AgentSession, AgentWorkspace, ChangedFileKind, FolderOrigin, FolderWorkspace, ProviderKind, SessionStatus};
use ratatui::{Terminal, backend::TestBackend};

use super::test_support::{default_bindings, run_git, test_app};
use super::{App, CenterMode, FocusPane, RightSection};

struct PlainFixture {
    app: App,
    made: PathBuf,
    outside: PathBuf,
    _tmp: dux_core::test_scratch::ScratchDir,
}

struct RestoreMode(PathBuf);

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

fn standalone_session(id: &str, folder: FolderWorkspace) -> AgentSession {
    let now = chrono::Utc::now();
    AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: ProviderKind::new("claude"),
        title: Some(id.to_string()),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: AgentWorkspace::Folder(folder),
    }
}

fn plain_fixture() -> PlainFixture {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let created = create_agent_folder(&root.join("agents"), "made").expect("create made");
    let chosen = root.join("chosen");
    std::fs::create_dir(&chosen).expect("create chosen");
    std::fs::write(chosen.join("mine.txt"), "mine\n").expect("write mine.txt");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).expect("create outside");
    std::fs::write(outside.join("secret.txt"), "secret\n").expect("write secret.txt");

    let mut app = test_app(default_bindings());
    app.engine.sessions.push(standalone_session(
        "made",
        FolderWorkspace {
            folder_path: created.path.to_string_lossy().into_owned(),
            origin: FolderOrigin::CreatedByDux(created.identity),
        },
    ));
    app.engine.sessions.push(standalone_session(
        "chosen",
        FolderWorkspace::chosen(chosen.to_string_lossy().into_owned()),
    ));
    let _ = app
        .engine
        .record_folder_repo_status("made", FolderRepoStatus::NoRepo);
    let _ = app
        .engine
        .record_folder_repo_status("chosen", FolderRepoStatus::NoRepo);
    app.rebuild_left_items();
    select_session(&mut app, "made");
    app.panes.right_hidden = false;
    app.focus = FocusPane::Files;
    app.right_section = RightSection::Unstaged;
    app.reload_changed_files();

    PlainFixture {
        app,
        made: created.path,
        outside,
        _tmp: tmp,
    }
}

fn select_session(app: &mut App, session_id: &str) {
    let items = app.left_items();
    let pos = items
        .iter()
        .position(|item| match item {
            super::LeftItem::Session(idx) => {
                app.engine.sessions.get(*idx).is_some_and(|s| s.id == session_id)
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("session {session_id} not in left_items"));
    app.selected_left = pos;
}

fn drain_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.drain_worker_events();
        app.drain_changes_tree_work();
        app.drain_pending_diff();
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "background work never settled");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn render_files_text(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| {
            let area = frame.area();
            app.render_files(frame, area);
        })
        .expect("draw files");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn plain_folder_empty_renders_no_files_yet_and_hides_marker() {
    let mut fx = plain_fixture();
    assert!(fx.made.join(MARKER_FILE_NAME).exists());
    drain_until(&mut fx.app, |app| {
        app.changes_tree.lists_for.as_deref() == Some("made")
    });

    assert!(fx.app.engine.staged_files.is_empty());
    assert!(fx.app.engine.unstaged_files.is_empty());

    let text = render_files_text(&mut fx.app, 50, 20);
    assert!(
        text.contains("Files (0)"),
        "expected Files (0) title, got:\n{text}"
    );
    assert!(
        text.contains("No files yet"),
        "expected empty state title, got:\n{text}"
    );
    assert!(
        text.contains("Files the agent creates in this folder")
            && text.contains("show up here."),
        "expected empty state sentence, got:\n{text}"
    );
    assert!(
        !text.contains(MARKER_FILE_NAME),
        "marker file must never appear:\n{text}"
    );
    assert!(
        !text.contains("Staged Changes") && !text.contains("Commit Message"),
        "plain folder must render one group with no git staging/commit UI:\n{text}"
    );
}

#[test]
fn plain_folder_lists_files_folded_dirs_and_symlinks_in_web_order_and_expands_lazily() {
    let mut fx = plain_fixture();
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/input.json"), "1\n2\n3\n4\n5\n").unwrap();
    std::fs::create_dir(fx.made.join("scripts")).unwrap();
    std::fs::write(fx.made.join("scripts/run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::write(fx.made.join("notes.md"), "a\nb\nc\n").unwrap();
    std::fs::write(fx.made.join("img.bin"), [0_u8, 1, 2, 3]).unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("link-outside")).unwrap();

    // A chmod 000 dir proves top-level listing never reads inside folded folders.
    let locked = fx.made.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("hidden.txt"), "x\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = RestoreMode(locked.clone());

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| {
        app.engine.unstaged_files.len() == 6
    });
    drop(_restore);

    let paths: Vec<&str> = fx
        .app
        .engine
        .unstaged_files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec![
            "data",
            "img.bin",
            "link-outside",
            "locked",
            "notes.md",
            "scripts"
        ],
        "plain folder entries must match web alphabetical order and hide the marker"
    );
    assert!(matches!(
        fx.app.engine.unstaged_files[0].kind,
        ChangedFileKind::LazyDirectory { .. }
    ));
    assert_eq!(
        fx.app.engine.unstaged_files[2].kind,
        ChangedFileKind::Symlink
    );
    assert_eq!(fx.app.engine.unstaged_files[4].additions, 3);
    assert!(fx.app.engine.unstaged_files[1].binary);

    let rendered = render_files_text(&mut fx.app, 60, 20);
    assert!(rendered.contains("Files (6)"), "{rendered}");
    assert!(rendered.contains("data/"), "{rendered}");
    assert!(rendered.contains("notes.md") && rendered.contains("+3"), "{rendered}");
    assert!(rendered.contains("link-outside"), "{rendered}");
    assert!(!rendered.contains("link-outside/"), "{rendered}");
    assert!(!rendered.contains(MARKER_FILE_NAME), "{rendered}");

    // Pressing Enter on `data/` expands it lazily.
    fx.app.files_index = 0;
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    drain_until(&mut fx.app, |app| {
        app.changes_tree.pending_listings.is_empty()
            && app.changes_row_count(RightSection::Unstaged) == 7
    });
    let expanded_row = fx
        .app
        .changes_row(RightSection::Unstaged, 1)
        .expect("child row under data/");
    let child_file = expanded_row.file().expect("file row");
    assert_eq!(child_file.path, "data/input.json");
    assert_eq!(child_file.additions, 5);

    // Pressing Enter on `data/` again collapses it.
    fx.app.files_index = 0;
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(fx.app.changes_row_count(RightSection::Unstaged), 6);

    // Pressing Enter on a symlink never follows it and says why.
    fx.app.files_index = 2; // link-outside
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    assert!(matches!(fx.app.center_mode, CenterMode::Agent));
    assert!(
        fx.app.status.text().contains("symbolic link")
            && fx.app.status.text().contains("does not follow links"),
        "expected symlink refusal, got: {}",
        fx.app.status.text()
    );
}

#[test]
fn plain_folder_refresh_updates_root_and_open_folders_and_stops_when_pane_hidden() {
    let mut fx = plain_fixture();
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/input.json"), "1\n2\n").unwrap();
    std::fs::write(fx.made.join("notes.md"), "a\n").unwrap();

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| {
        app.changes_tree.lists_for.as_deref() == Some("made")
            && app.engine.unstaged_files.len() == 2
    });

    // Open `data/`.
    fx.app.files_index = 0;
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    drain_until(&mut fx.app, |app| {
        app.changes_tree.pending_listings.is_empty()
            && app.changes_row_count(RightSection::Unstaged) == 3
    });

    // Mutate both root and inside the open folder, then trigger a refresh.
    std::fs::write(fx.made.join("added.md"), "x\ny\n").unwrap();
    std::fs::write(fx.made.join("data/input.json"), "1\n2\n3\n4\n").unwrap();
    std::fs::write(fx.made.join("data/extra.txt"), "extra\n").unwrap();

    let watch = fx
        .app
        .engine
        .watched_worktree_path()
        .expect("plain folder is watched while pane is visible");
    fx.app.engine.spawn_changed_files_refresh(watch);
    drain_until(&mut fx.app, |app| {
        app.changes_tree.pending_listings.is_empty()
            && app.engine.unstaged_files.iter().any(|f| f.path == "added.md")
            && app.changes_rows(RightSection::Unstaged).iter().any(|r| {
                r.file().is_some_and(|f| f.path == "data/extra.txt")
            })
            && app.changes_rows(RightSection::Unstaged).iter().any(|r| {
                r.file().is_some_and(|f| f.path == "data/input.json" && f.additions == 4)
            })
    });

    // Hiding the Changes pane stops watching the plain folder immediately.
    fx.app.toggle_git_pane_removed();
    assert!(fx.app.panes.right_hidden);
    assert!(
        fx.app.engine.watched_worktree_path().is_none(),
        "plain folder must not be watched while the Changes pane is hidden"
    );

    // Restoring the Changes pane re-enrols the plain folder and reads it.
    fx.app.toggle_git_pane_removed();
    assert!(!fx.app.panes.right_hidden);
    assert_eq!(
        fx.app.engine.watched_worktree_path().as_deref(),
        Some(fx.made.as_path())
    );
}

#[test]
fn plain_folder_opening_file_renders_like_new_git_file() {
    let mut fx = plain_fixture();
    std::fs::write(fx.made.join("notes.md"), "alpha\nbeta\ngamma\n").unwrap();

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 1);

    fx.app.files_index = 0;
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    drain_until(&mut fx.app, |app| app.pending_diff.is_none());

    let CenterMode::Diff {
        lines, rel_path, ..
    } = &fx.app.center_mode
    else {
        panic!("expected CenterMode::Diff after opening plain-folder file");
    };
    assert_eq!(rel_path, "notes.md");
    let rendered: String = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("+++ b/notes.md"), "{rendered}");
    assert!(rendered.contains("+alpha"), "{rendered}");
    assert!(rendered.contains("+beta"), "{rendered}");
    assert!(rendered.contains("+gamma"), "{rendered}");
}

#[test]
fn plain_folder_becomes_git_repo_on_next_refresh_and_chosen_folder_stays_quiet() {
    let mut fx = plain_fixture();

    // A user-chosen standalone folder with no git repository stays quiet unchanged.
    select_session(&mut fx.app, "chosen");
    fx.app.reload_changed_files();
    let chosen_text = render_files_text(&mut fx.app, 50, 20);
    assert!(
        chosen_text.contains("no git repository"),
        "user-chosen folder must keep its quiet message:\n{chosen_text}"
    );
    assert!(
        !chosen_text.contains("mine.txt"),
        "user-chosen folder must not list its files:\n{chosen_text}"
    );

    // Back to the dux-created folder: list a file, then turn it into a git repo.
    select_session(&mut fx.app, "made");
    std::fs::write(fx.made.join("notes.md"), "first\n").unwrap();
    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 1);

    run_git(&fx.made, &["init", "-q", "-b", "main"]);
    run_git(&fx.made, &["config", "user.name", "test"]);
    run_git(&fx.made, &["config", "user.email", "t@t"]);
    run_git(&fx.made, &["add", "notes.md"]);
    run_git(&fx.made, &["commit", "-q", "-m", "init"]);
    std::fs::write(fx.made.join("notes.md"), "first\nsecond\n").unwrap();
    std::fs::write(fx.made.join("untracked.txt"), "new\n").unwrap();

    let watch = fx
        .app
        .engine
        .watched_worktree_path()
        .expect("made is watched");
    fx.app.engine.spawn_changed_files_refresh(watch);
    drain_until(&mut fx.app, |app| {
        app.engine.folder_repo_status("made") == FolderRepoStatus::WorkingRepo
            && app
                .engine
                .unstaged_files
                .iter()
                .any(|f| f.path == "notes.md" && f.status.trim() == "M")
            && app
                .engine
                .unstaged_files
                .iter()
                .any(|f| f.path == "untracked.txt")
    });

    let git_text = render_files_text(&mut fx.app, 50, 20);
    assert!(
        git_text.contains("Changes ("),
        "after git init, pane must switch back to git Changes list:\n{git_text}"
    );
}
