use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dux_core::agent_folders::{MARKER_FILE_NAME, create_agent_folder};
use dux_core::git::FolderRepoStatus;
use dux_core::model::{
    AgentSession, AgentWorkspace, ChangedFileKind, FolderOrigin, FolderWorkspace, ProviderKind,
    SessionStatus,
};
use ratatui::{Terminal, backend::TestBackend};

use super::test_support::{default_bindings, run_git, test_app};
use super::{
    App, CenterMode, ConfirmAnswer, ConfirmFocus, FocusPane, FullscreenOverlay, InputTarget,
    PromptState, RightSection,
};
use crate::keybindings::{Action, BINDING_DEFS, HintContext};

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
    let _ = app.engine.record_folder_repo_status(
        "made",
        FolderRepoStatus::NoRepo,
        std::time::Instant::now(),
    );
    let _ = app.engine.record_folder_repo_status(
        "chosen",
        FolderRepoStatus::NoRepo,
        std::time::Instant::now(),
    );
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
            super::LeftItem::Session(idx) => app
                .engine
                .sessions
                .get(*idx)
                .is_some_and(|s| s.id == session_id),
            _ => false,
        })
        .unwrap_or_else(|| panic!("session {session_id} not in left_items"));
    app.selected_left = pos;
}

#[track_caller]
fn drain_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let waiting_at = std::panic::Location::caller();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        app.drain_worker_events();
        app.drain_changes_tree_work();
        app.drain_pending_diff();
        if done(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the wait at {waiting_at} never settled; status: {:?}; folder statuses: {:?}; watched path: {:?}",
            app.status.message(),
            app.engine
                .sessions
                .iter()
                .map(|s| (s.id.clone(), app.engine.folder_repo_status(&s.id)))
                .collect::<Vec<_>>(),
            app.engine.watched_worktree_path(),
        );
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
        text.contains("Files the agent creates in this folder") && text.contains("show up here."),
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
    let restore_mode = RestoreMode(locked.clone());

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 6);
    drop(restore_mode);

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
    assert!(
        rendered.contains("notes.md") && rendered.contains("+3"),
        "{rendered}"
    );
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
            && app
                .engine
                .unstaged_files
                .iter()
                .any(|f| f.path == "added.md")
            && app
                .changes_rows(RightSection::Unstaged)
                .iter()
                .any(|r| r.file().is_some_and(|f| f.path == "data/extra.txt"))
            && app.changes_rows(RightSection::Unstaged).iter().any(|r| {
                r.file()
                    .is_some_and(|f| f.path == "data/input.json" && f.additions == 4)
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

/// A plain-folder poll that cannot read the folder is a failure the panel hears
/// about, not a tick that silently leaves it stale; the shared streak says it
/// once, in the same sentence the browser gets.
#[test]
fn a_failing_plain_folder_poll_warns_once_on_the_status_line() {
    let mut fx = plain_fixture();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 1);

    // A regular file where the folder was: git still reports no repository, so
    // the poll is a read that fails rather than a repository change.
    std::fs::remove_dir_all(&fx.made).unwrap();
    std::fs::write(&fx.made, "no longer a folder\n").unwrap();
    // A look that began between the removal and the write may have found the
    // path missing; a newer verdict makes the engine refuse that older one.
    let _ =
        fx.app
            .engine
            .record_folder_repo_status("made", FolderRepoStatus::NoRepo, Instant::now());

    // A short test cadence reaches and passes the warning threshold without
    // waiting on real seconds.
    fx.app
        .engine
        .has_active_processes
        .store(true, std::sync::atomic::Ordering::Relaxed);
    fx.app.engine.spawn_changed_files_poller_with_interval(
        Duration::from_millis(1),
        Duration::from_millis(1),
    );

    drain_until(&mut fx.app, |app| {
        app.status
            .message()
            .contains("cannot list the changed files")
    });
    assert_eq!(
        fx.app.status.message(),
        dux_core::changes_status::CHANGED_FILES_STUCK,
        "the poller's failure paints the shared sentence"
    );
    let first_shown = fx
        .app
        .status
        .showing()
        .expect("the warning must be showing on the status line");
    let reads_at_warn = fx.app.engine.changed_files_read_count();
    let extra_ticks = u64::from(dux_core::changes_status::ERROR_WARN_THRESHOLD) + 2;

    // Keep polling and draining well past the first warning: a second warning
    // under the same key bumps the status's generation, and one under another
    // key adds a second entry.
    drain_until(&mut fx.app, |app| {
        app.engine.changed_files_read_count() >= reads_at_warn + extra_ticks
    });
    assert_eq!(
        fx.app.status.showing(),
        Some(first_shown.clone()),
        "continuing failed ticks must not emit a second warning"
    );
    assert_eq!(
        fx.app.status.snapshot().len(),
        1,
        "no additional warning may be queued while failures continue"
    );

    // Dismissing the warning and continuing to fail must stay silent too.
    assert!(fx.app.status.clear_shown(&first_shown, Instant::now()));
    let reads_after_clear = fx.app.engine.changed_files_read_count();
    drain_until(&mut fx.app, |app| {
        app.engine.changed_files_read_count() >= reads_after_clear + extra_ticks
    });
    assert_eq!(
        fx.app.status.showing(),
        None,
        "further failed ticks after dismissal must not warn again"
    );
}

/// Every way the Changes pane leaves the screen must stop a plain folder's open
/// folders from being listed again: a refresh that lands meanwhile replaces no
/// rows the user cannot see.
fn assert_nothing_relisted(app: &mut App, what: &str) {
    app.sync_changes_pane_visibility();
    assert!(
        !app.changes_pane_is_visible(),
        "{what}: the pane must be off screen"
    );
    assert!(
        app.engine.watched_worktree_path().is_none(),
        "{what}: a hidden pane must not watch the plain folder"
    );
    app.engine.changed_files_revision = app.engine.changed_files_revision.wrapping_add(1);
    app.reconcile_changes_tree();
    assert!(
        app.changes_tree.pending_listings.is_empty(),
        "{what}: an open folder must not be listed while the pane is off screen"
    );
    assert!(
        app.changes_rows(RightSection::Unstaged)
            .iter()
            .any(|row| row.file().is_some_and(|f| f.path == "data/input.json")),
        "{what}: the rows already on screen stay put"
    );
}

#[test]
fn plain_folder_refresh_does_not_relist_open_folders_while_the_pane_is_off_screen() {
    let mut fx = plain_fixture();
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/input.json"), "1\n").unwrap();

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| {
        app.changes_tree.lists_for.as_deref() == Some("made")
            && app.engine.unstaged_files.len() == 1
    });
    fx.app.files_index = 0;
    fx.app.handle_key(key(KeyCode::Enter)).unwrap();
    drain_until(&mut fx.app, |app| {
        app.changes_tree.pending_listings.is_empty()
            && app.changes_row_count(RightSection::Unstaged) == 2
    });

    // The pane toggled away.
    fx.app.toggle_git_pane_removed();
    assert_nothing_relisted(&mut fx.app, "toggled off");
    fx.app.toggle_git_pane_removed();

    // The agent fullscreen over the whole layout.
    fx.app.fullscreen_overlay = FullscreenOverlay::Agent;
    assert_nothing_relisted(&mut fx.app, "agent fullscreen");
    fx.app.fullscreen_overlay = FullscreenOverlay::None;

    // The server log viewer, which takes the screen until it is closed.
    std::fs::write(fx.made.join("dux.log"), "").unwrap();
    fx.app.server_log_viewer = Some(crate::server_screen::ServerLogViewer::open(
        fx.made.join("dux.log"),
        10,
    ));
    assert_nothing_relisted(&mut fx.app, "server log viewer");
    fx.app.server_log_viewer = None;

    // Showing the pane again re-enrols the folder and reads it afresh.
    fx.app.sync_changes_pane_visibility();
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
        .map(std::string::ToString::to_string)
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

fn render_full_buffer(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| app.render(frame)).expect("draw");
    terminal.backend().buffer().clone()
}

fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn assert_chipped_in_buffer(
    app: &App,
    buf: &ratatui::buffer::Buffer,
    needle: &str,
    expected_chips: usize,
) {
    let width = usize::from(buf.area.width);
    let cells = buf.content();
    let mut chip_count = 0usize;
    for y in 0..usize::from(buf.area.height) {
        let row = &cells[y * width..(y + 1) * width];
        let text: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
        let mut start = 0usize;
        while let Some(offset) = text[start..].find(needle) {
            let byte_idx = start + offset;
            let col = text[..byte_idx].chars().count();
            let cell = &row[col];
            let chip = app.theme.name_style();
            if (Some(cell.fg), Some(cell.bg)) == (chip.fg, chip.bg) {
                chip_count += 1;
            }
            start = byte_idx + needle.len();
        }
    }
    assert_eq!(
        chip_count,
        expected_chips,
        "expected {expected_chips} chip occurrence(s) of {needle:?}, found {chip_count}:\n{}",
        buffer_text(buf)
    );
}

fn first_bound_key(action: Action) -> KeyEvent {
    let combo = crate::keybindings::BINDING_DEFS
        .iter()
        .find(|def| def.action == action)
        .and_then(|def| def.default_keys.first())
        .copied()
        .unwrap_or_else(|| panic!("expected default binding for {action:?}"));
    KeyEvent::new(*combo.codes.into_iter().next().unwrap(), combo.modifiers)
}

#[test]
fn plain_folder_discard_dialog_uses_web_wording_chips_and_cancel_focus() {
    let mut fx = plain_fixture();
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/a.txt"), "a\n").unwrap();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("link-outside")).unwrap();

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 3);

    // Order is data/, link-outside, notes.md.
    for (index, expected_name) in [(0, "data/"), (1, "link-outside"), (2, "notes.md")] {
        fx.app.focus = FocusPane::Files;
        fx.app.files_index = index;
        let discard_key = first_bound_key(Action::DiscardChanges);
        fx.app.handle_key(discard_key).unwrap();
        assert!(
            matches!(
                fx.app.prompt,
                PromptState::ConfirmDiscardFile {
                    focus: ConfirmFocus::Cancel,
                    ..
                }
            ),
            "expected Cancel-focused discard prompt for {expected_name}, got {:?}",
            fx.app.prompt
        );

        let buf = render_full_buffer(&mut fx.app, 100, 30);
        let text = buffer_text(&buf);
        let flat = text
            .replace('\u{2502}', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            text.contains("╭Discard─") && !text.contains("Delete Folder"),
            "expected Discard title for {expected_name}, got:\n{text}"
        );
        assert!(
            flat.contains(&format!("Discard {expected_name} ?")),
            "expected plain-folder question for {expected_name}, got:\n{flat}"
        );
        assert!(
            flat.contains(&format!(
                "{expected_name} will be permanently DELETED from disk. This action cannot be undone."
            )),
            "expected plain-folder delete warning for {expected_name}, got:\n{flat}"
        );
        assert_chipped_in_buffer(&fx.app, &buf, expected_name, 2);

        // Pressing Enter while Cancel is focused cancels without deleting anything.
        fx.app.handle_key(key(KeyCode::Enter)).unwrap();
        assert!(matches!(fx.app.prompt, PromptState::None));
    }
    assert!(fx.made.join("data/a.txt").exists());
    assert!(fx.made.join("notes.md").exists());
    assert!(fx.made.join("link-outside").symlink_metadata().is_ok());
}

#[test]
fn plain_folder_discard_deletes_file_folder_and_link_and_refuses_occupied() {
    let mut fx = plain_fixture();
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/a.txt"), "a\n").unwrap();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("link-outside")).unwrap();

    // A nested folder occupied by another standalone agent must be refused.
    let nested = fx.made.join("nested-agent");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("keep.txt"), "keep\n").unwrap();
    fx.app.engine.sessions.push(standalone_session(
        "occupant",
        FolderWorkspace {
            folder_path: nested.to_string_lossy().into_owned(),
            origin: FolderOrigin::Chosen,
        },
    ));
    fx.app.rebuild_left_items();
    select_session(&mut fx.app, "made");

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 4);

    // Confirm discard of `notes.md` (index 3).
    fx.app.files_index = 3;
    fx.app.confirm_discard_selected_file();
    fx.app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
    drain_until(&mut fx.app, |app| {
        app.engine.unstaged_files.len() == 3 && !fx.made.join("notes.md").exists()
    });
    assert_eq!(
        fx.app.status.text(),
        "Deleted notes.md from disk.",
        "the success sentence names what left the disk"
    );

    // Confirm discard of `link-outside` (index 1): unlinks symlink, target untouched.
    fx.app.files_index = 1;
    fx.app.confirm_discard_selected_file();
    fx.app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
    drain_until(&mut fx.app, |app| {
        app.engine.unstaged_files.len() == 2
            && fx.made.join("link-outside").symlink_metadata().is_err()
    });
    assert_eq!(fx.app.status.text(), "Deleted link-outside from disk.");
    assert!(
        fx.outside.join("secret.txt").exists(),
        "unlinking a symlink must never touch its target"
    );

    // Confirm discard of `data/` (index 0): deletes folder recursively.
    fx.app.files_index = 0;
    fx.app.confirm_discard_selected_file();
    fx.app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
    drain_until(&mut fx.app, |app| {
        app.engine.unstaged_files.len() == 1 && !fx.made.join("data").exists()
    });
    assert_eq!(fx.app.status.text(), "Deleted data/ from disk.");

    // Confirm discard of `nested-agent/` (now index 0): refused because `occupant` lives there.
    fx.app.files_index = 0;
    fx.app.confirm_discard_selected_file();
    fx.app.resolve_confirm_discard_file(ConfirmAnswer::Confirm);
    drain_until(&mut fx.app, |app| {
        app.status.text().contains("occupant") || app.status.text().contains("nested-agent")
    });
    assert!(
        nested.join("keep.txt").exists(),
        "occupied folder must not be deleted"
    );

    // Direct attempt to discard the marker file is refused with the shared sentence.
    fx.app
        .start_plain_folder_discard(MARKER_FILE_NAME, &ChangedFileKind::File);
    assert!(
        fx.app.status.text().contains(MARKER_FILE_NAME)
            && fx.app.status.text().contains("will not delete it"),
        "expected marker refusal, got: {}",
        fx.app.status.text()
    );
    assert!(
        fx.made.join(MARKER_FILE_NAME).exists(),
        "marker file must remain untouched"
    );
}

/// Reaching git-only actions by key refuses each with the shared words, and never
/// with the "no changes to show" a git-empty pane would use; push and pull say
/// who made the standalone folder.
fn refuse_git_only_keys_in_a_plain_folder(fx: &mut PlainFixture) {
    fx.app.focus = FocusPane::Files;
    fx.app.files_index = 1; // notes.md
    let plain_refusal = "This folder has no git repository, so that action is not available here. \
                        Run git init in it and dux will track its changes.";
    for action in [
        Action::StageUnstage,
        Action::CommitChanges,
        Action::EngageCommitInput,
    ] {
        fx.app.status =
            crate::statusline::KeyedStatusController::with_clear_after(Duration::from_secs(5));
        let ev = first_bound_key(action);
        fx.app.handle_key(ev).unwrap();
        assert_eq!(fx.app.input_target, InputTarget::None);
        let msg = fx.app.status.text();
        assert_eq!(
            msg, plain_refusal,
            "reaching {action:?} on a plain folder must refuse with the shared sentence"
        );
        assert!(
            !msg.to_lowercase().contains("no changes to show"),
            "a plain folder's files are on screen, so {action:?} must not say there are none: {msg:?}"
        );
    }
    let push_refusal = format!(
        "Agent \"made\" is a standalone agent: it runs in a folder dux created and has no branch \
         of its own, so there is nothing to push. {}",
        dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY
    );
    let pull_refusal = format!(
        "Agent \"made\" is a standalone agent: it runs in a folder dux created and has no branch \
         of its own, so there is nothing to pull into. {}",
        dux_core::engine::STANDALONE_ADD_AS_PROJECT_REMEDY
    );
    for (action, expected) in [
        (Action::PushToRemote, push_refusal.as_str()),
        (Action::PullFromRemote, pull_refusal.as_str()),
    ] {
        fx.app.status =
            crate::statusline::KeyedStatusController::with_clear_after(Duration::from_secs(5));
        fx.app.handle_key(first_bound_key(action)).unwrap();
        assert_eq!(
            fx.app.status.text(),
            expected,
            "reaching {action:?} must say who made the standalone folder"
        );
    }

    // A folder the person chose says who chose it.
    select_session(&mut fx.app, "chosen");
    fx.app.status =
        crate::statusline::KeyedStatusController::with_clear_after(Duration::from_secs(5));
    fx.app
        .handle_key(first_bound_key(Action::PushToRemote))
        .unwrap();
    let chosen_msg = fx.app.status.text();
    assert!(
        chosen_msg.contains("a folder you chose") && !chosen_msg.contains("a folder dux created"),
        "a chosen folder's refusal must say so, got: {chosen_msg:?}"
    );
}

#[test]
fn plain_folder_hides_and_refuses_git_only_actions_across_hints_help_and_palette() {
    let mut fx = plain_fixture();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("link-outside")).unwrap();

    fx.app.reload_changed_files();
    drain_until(&mut fx.app, |app| app.engine.unstaged_files.len() == 2);

    // 1. Files pane hint line omits stage/unstage, keeps search.
    let hint_text = fx.app.files_hint_line(120).to_string();
    assert!(
        !hint_text.contains("stage/unstage"),
        "files hint line must hide stage/unstage on a plain folder: {hint_text}"
    );
    assert!(hint_text.contains("search"), "{hint_text}");

    // 2. Footer hints for Files omit git-only actions and keep Discard / Move / Search.
    fx.app.files_index = 1; // notes.md
    let files_hints = fx.app.footer_hints_for(HintContext::Files);
    let files_labels: Vec<&str> = files_hints.iter().map(|(_, label)| *label).collect();
    for forbidden in ["Stage/Unstage", "Commit", "Commit msg", "Push", "Pull"] {
        assert!(
            !files_labels.contains(&forbidden),
            "Files footer hints must omit {forbidden:?}, got {files_labels:?}"
        );
    }
    assert!(files_labels.contains(&"Discard"), "{files_labels:?}");
    assert!(files_labels.contains(&"Diff"), "{files_labels:?}");

    // On a symlink row, Diff hint is also omitted because links are never followed.
    fx.app.files_index = 0; // link-outside
    let link_hints = fx.app.footer_hints_for(HintContext::Files);
    let link_labels: Vec<&str> = link_hints.iter().map(|(_, label)| *label).collect();
    assert!(
        !link_labels.contains(&"Diff"),
        "symlink row must not offer Diff hint, got {link_labels:?}"
    );

    // LeftSession footer hints omit Fork.
    let left_hints = fx.app.footer_hints_for(HintContext::LeftSession);
    let left_labels: Vec<&str> = left_hints.iter().map(|(_, label)| *label).collect();
    assert!(
        !left_labels.contains(&"Fork"),
        "LeftSession hints must omit Fork for a plain folder, got {left_labels:?}"
    );

    // 3. Help overlay omits git-only bindings and the Commit input section.
    let help_text: String = fx
        .app
        .help_content_lines(100)
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for forbidden in [
        "Stage or unstage",
        "Commit staged changes",
        "Write a commit message",
        "Push to remote",
        "Pull from remote",
        "Commit input",
        "Fork selected agent",
    ] {
        assert!(
            !help_text.contains(forbidden),
            "help overlay must omit {forbidden:?} for a plain folder"
        );
    }

    // 4. Command palette omits all git-only actions.
    let palette_actions: Vec<Action> = fx
        .app
        .filtered_palette_commands("")
        .into_iter()
        .map(|b| b.action)
        .collect();
    for forbidden in [
        Action::StageUnstage,
        Action::CommitChanges,
        Action::EngageCommitInput,
        Action::ExitCommitInput,
        Action::PushToRemote,
        Action::PullFromRemote,
        Action::ForkAgent,
        Action::RerunStartupCommandOnAgent,
        Action::RecreateWorkingCopy,
    ] {
        assert!(
            !palette_actions.contains(&forbidden),
            "command palette must omit {forbidden:?} for a plain folder"
        );
    }

    // 5. Reaching git-only actions by key refuses each with the shared words.
    refuse_git_only_keys_in_a_plain_folder(&mut fx);
}

/// The actions the command palette lists for the selected agent.
fn palette_actions(app: &App) -> Vec<Action> {
    app.filtered_palette_commands("")
        .into_iter()
        .map(|binding| binding.action)
        .collect()
}

/// A standalone agent's folder never offers fork, the startup-command rerun,
/// the working-copy recreate or the worktree manager, whatever git makes of the
/// folder, while a managed worktree keeps them as always.
#[test]
fn only_a_managed_worktree_lists_the_fork_command() {
    let mut fx = plain_fixture();
    // The folder the user chose is a repository's top level here, so it is no
    // longer a plain folder and this is the case the plain-folder rule missed.
    let _ = fx.app.engine.record_folder_repo_status(
        "chosen",
        FolderRepoStatus::WorkingRepo,
        std::time::Instant::now(),
    );
    for standalone in ["chosen", "made"] {
        select_session(&mut fx.app, standalone);
        let actions = palette_actions(&fx.app);
        for absent in [
            Action::ForkAgent,
            Action::RerunStartupCommandOnAgent,
            Action::RecreateWorkingCopy,
            Action::ManageWorktrees,
        ] {
            assert!(
                !actions.contains(&absent),
                "a standalone agent at {standalone} must list no {absent:?}, got {actions:?}"
            );
        }
    }

    select_session(&mut fx.app, "session-1");
    let actions = palette_actions(&fx.app);
    for present in [
        Action::ForkAgent,
        Action::RerunStartupCommandOnAgent,
        Action::ManageWorktrees,
    ] {
        assert!(
            actions.contains(&present),
            "a managed worktree keeps {present:?}, got {actions:?}"
        );
    }
    assert!(
        !actions.contains(&Action::RecreateWorkingCopy),
        "a managed worktree whose folder is still there has no recreate-working-copy command: \
         it exists only while the folder is gone. got {actions:?}"
    );
}

/// The plain-folder list may only add what the standalone list does not already
/// hide, since a plain folder is always a standalone agent.
#[test]
fn no_action_is_listed_as_both_git_only_and_standalone_absent() {
    let actions = BINDING_DEFS.iter().map(|def| def.action).chain(
        dux_core::palette::PALETTE_COMMANDS
            .iter()
            .map(|command| command.action),
    );
    for action in actions {
        assert!(
            !(App::is_git_only_action(action) && App::is_standalone_absent_action(action)),
            "{action:?} is absent for a plain folder and for every standalone agent at once, \
             so the plain-folder list repeats what the standalone list already hides"
        );
    }
}

/// A standalone agent's folder can be a repository, but a repository does not
/// give the agent a branch: its hints and help overlay hide what the palette
/// already hides for it.
#[test]
fn a_standalone_agent_in_a_repository_hides_the_branch_commands_from_hints_and_help() {
    let mut fx = plain_fixture();
    let _ = fx.app.engine.record_folder_repo_status(
        "chosen",
        FolderRepoStatus::WorkingRepo,
        std::time::Instant::now(),
    );
    select_session(&mut fx.app, "chosen");

    let help_text: String = fx
        .app
        .help_content_lines(100)
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut shown = 0;
    for def in BINDING_DEFS
        .iter()
        .filter(|def| App::is_standalone_absent_action(def.action))
    {
        for &(ctx, label) in def.hint_contexts {
            shown += 1;
            let labels: Vec<&str> = fx
                .app
                .footer_hints_for(ctx)
                .iter()
                .map(|(_, label)| *label)
                .collect();
            assert!(
                !labels.contains(&label),
                "a standalone agent has no branch, so its {ctx:?} hints must not offer \
                 {label:?}, got {labels:?}"
            );
        }
        if let Some(help) = &def.help {
            shown += 1;
            assert!(
                !help_text.contains(help.description),
                "a standalone agent has no branch, so its help must not list {:?}",
                help.description
            );
        }
    }
    assert!(
        shown > 0,
        "no action the palette hides from a standalone agent reaches its hints or its help, so \
         this test would prove nothing"
    );
}
