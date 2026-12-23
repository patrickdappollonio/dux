//! Deleting a standalone agent together with its folder.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::branch_history::BranchDeleteRequest;
use crate::engine::test_support::{
    sample_project, sample_session, sample_standalone_session, spawn_cat, test_engine,
};
use crate::engine::{
    BeginDeleteSessionOutcome, Engine, FolderFate, FolderOnDelete, WorktreeOnDelete,
    WorktreeRemoval,
};
use crate::ids::TabId;
use crate::model::{AgentSession, AgentWorkspace, FolderOrigin, FolderWorkspace};
use crate::worker::WorkerEvent;

/// A standalone agent whose folder dux created under `root`.
fn created_agent(engine: &mut Engine, id: &str, root: &Path) -> PathBuf {
    let created = crate::agent_folders::create_agent_folder(root, id).unwrap();
    let mut session = sample_standalone_session(id, &created.path.to_string_lossy());
    session.workspace = AgentWorkspace::Folder(FolderWorkspace {
        folder_path: created.path.to_string_lossy().into_owned(),
        origin: FolderOrigin::CreatedByDux(created.identity),
    });
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);
    created.path
}

/// Begin the delete and, when it runs inline, delete the record, as both
/// surfaces do.
fn delete(engine: &mut Engine, id: &str, folder: FolderOnDelete) -> BeginDeleteSessionOutcome {
    let outcome = engine.begin_delete_session_full(
        id,
        WorktreeOnDelete::Keep,
        &BranchDeleteRequest::from_legacy(None),
        folder,
    );
    if let BeginDeleteSessionOutcome::Inline { .. } = outcome {
        engine
            .finish_delete_session(id)
            .expect("the record is deleted");
    }
    outcome
}

/// Whether `outcome` is an inline delete that had nothing to remove but the
/// folder, and `fate` says what became of it.
fn folder_fate_is(outcome: &BeginDeleteSessionOutcome, fate: &FolderFate) -> bool {
    let BeginDeleteSessionOutcome::Inline {
        removal: WorktreeRemoval::NothingToRemove { folder, .. },
    } = outcome
    else {
        return false;
    };
    folder == fate
}

/// Delete an agent through the wire, asking `delete_folder` about its folder.
fn delete_over_wire(
    engine: &mut Engine,
    session_id: &str,
    delete_folder: Option<bool>,
) -> anyhow::Result<crate::wire::WireCommandOutcome> {
    engine.apply_wire(crate::wire::WireCommand::DeleteSession {
        session_id: session_id.to_string(),
        delete_worktree: false,
        delete_branch: None,
        branches: None,
        delete_folder,
    })
}

/// A program in its own session whose current folder is `cwd`, killed when
/// dropped.
struct Sleeper(std::process::Child);

impl Sleeper {
    fn start(cwd: &Path) -> Self {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 30"]).current_dir(cwd);
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        Self(command.spawn().expect("spawn sleep"))
    }

    fn session(&self) -> crate::process_sessions::ProcessSession {
        crate::process_sessions::ProcessSession::started_now(self.0.id())
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pending_rows(engine: &Engine) -> Vec<String> {
    engine
        .session_store
        .load_pending_folder_removals()
        .unwrap()
        .into_iter()
        .map(|row| row.session_id)
        .collect()
}

/// The final the folder removal ends on, as text.
fn folder_final(engine: &Engine) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(WorkerEvent::StatusOpCompleted { resolved }) => return format!("{resolved:?}"),
            Ok(WorkerEvent::PollerStatus(status))
                if status.tone != crate::statusline::StatusTone::Busy =>
            {
                return format!("{status:?}");
            }
            Ok(_) | Err(_) => {}
        }
        assert!(Instant::now() < deadline, "the folder removal never ended");
    }
}

#[test]
fn deleting_an_agent_with_the_folder_dux_created_deletes_the_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::create_dir_all(folder.join("notes")).unwrap();
    std::fs::write(folder.join("notes/a.md"), "x").unwrap();

    let outcome = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert!(
        folder_fate_is(&outcome, &FolderFate::Deleting),
        "{outcome:?}"
    );
    let text = folder_final(&engine);
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

/// A second agent using the folder keeps it, and the delete names that agent.
#[test]
fn deleting_the_agent_dux_made_the_folder_for_keeps_it_while_another_agent_uses_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("a.md"), "x").unwrap();
    engine.sessions.push(sample_standalone_session(
        "other",
        &folder.to_string_lossy(),
    ));

    let outcome = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let BeginDeleteSessionOutcome::Inline { removal } = &outcome else {
        panic!("the delete runs inline: {outcome:?}");
    };
    assert_eq!(
        *removal,
        WorktreeRemoval::NothingToRemove {
            folder_label: crate::home_path::shorten_home(&folder),
            folder: FolderFate::KeptShared {
                agent: "other-title".to_string()
            },
        }
    );
    let facts = crate::wire::DeleteReportFacts {
        label: "otter".to_string(),
        ..crate::wire::DeleteReportFacts::default()
    };
    let said = crate::wire::delete_session_status_message(&facts, removal);
    assert!(said.message().contains("other-title"), "{}", said.message());
    assert!(engine.pending_folder_removals.is_empty());
    assert!(folder.join("a.md").exists());
}

/// An agent working in a folder inside the one dux created keeps it too, and
/// the delete names that agent.
#[test]
fn an_agent_in_a_subfolder_keeps_the_folder_and_the_delete_names_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let inside = folder.join("sub");
    std::fs::create_dir(&inside).unwrap();
    engine.sessions.push(sample_standalone_session(
        "inner",
        &inside.to_string_lossy(),
    ));

    let outcome = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert!(
        folder_fate_is(
            &outcome,
            &FolderFate::KeptShared {
                agent: "inner-title".to_string()
            }
        ),
        "{outcome:?}"
    );
    assert!(engine.pending_folder_removals.is_empty());
    assert!(inside.exists());
}

#[test]
fn keeping_the_folder_dux_created_leaves_it_with_everything_in_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("a.md"), "x").unwrap();
    let outcome = delete(&mut engine, "otter", FolderOnDelete::Keep);
    assert!(folder_fate_is(&outcome, &FolderFate::KeptCreated));
    assert!(folder.join("a.md").exists());
}

fn marker_is_there(folder: &Path) -> bool {
    folder.join(crate::agent_folders::MARKER_FILE_NAME).exists()
}

fn wait_for_marker_to_go(folder: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while marker_is_there(folder) {
        assert!(
            Instant::now() < deadline,
            "the marker file was never removed"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A folder the delete keeps is the person's from then on, so nothing in it
/// says dux may delete it.
#[test]
fn keeping_the_folder_dux_created_lets_go_of_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("a.md"), "x").unwrap();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Keep);
    wait_for_marker_to_go(&folder);
    assert!(folder.join("a.md").exists());
}

#[test]
fn a_folder_kept_because_a_program_works_in_it_is_let_go_of() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let _program = Sleeper::start(&folder);
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("Kept the folder"), "{text}");
    wait_for_marker_to_go(&folder);
    assert!(folder.is_dir());
}

/// A folder kept because another agent uses it is let go of, so nothing in it
/// says dux may delete it later.
#[test]
fn a_folder_kept_because_another_agent_uses_it_is_let_go_of() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine.sessions.push(sample_standalone_session(
        "other",
        &folder.to_string_lossy(),
    ));
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    wait_for_marker_to_go(&folder);
    assert!(folder.is_dir());
}

/// A deletion whose work cannot start keeps the folder as the person's, as
/// any other ending that keeps it does: no record and no mark is left for a
/// later start to delete it by.
#[test]
fn a_deletion_whose_work_cannot_start_lets_go_of_the_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    crate::engine::fail_next_worker_spawn();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(
        text.contains("could not start the background work that deletes it"),
        "{text}"
    );
    assert_eq!(pending_rows(&engine), Vec::<String>::new());
    wait_for_marker_to_go(&folder);
    assert!(folder.is_dir());
    assert!(!engine.worktree_ops().is_being_removed(&folder));
}

/// A git worktree inside a folder dux created for a standalone agent keeps
/// the folder, whatever repository it belongs to: dux finds it by its `.git`
/// file, says what it found, and deletes nothing.
#[test]
fn a_created_folder_holding_a_git_worktree_is_kept_and_says_so() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let out = crate::test_git::fixture_git()
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&repo, &["init", "--initial-branch=main"]);
    git(
        &repo,
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let inner = folder.join("checkout");
    git(
        &repo,
        &["worktree", "add", "-b", "mine", inner.to_str().unwrap()],
    );
    std::fs::write(inner.join("work.txt"), "mine").unwrap();
    std::fs::write(folder.join("notes.txt"), "the agent's").unwrap();

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(
        text.contains(&format!(
            "the worktree at {} is inside it",
            crate::home_path::shorten_home(&inner)
        )),
        "{text}"
    );
    assert!(inner.join("work.txt").is_file());
    assert!(folder.join("notes.txt").is_file(), "nothing was deleted");
    assert_eq!(pending_rows(&engine), Vec::<String>::new());
}

/// A folder with a subfolder dux cannot read is kept whole, since dux cannot
/// tell whether a worktree is in there: the final names the subfolder, and
/// the deletion is not tried again.
#[test]
fn a_folder_dux_cannot_look_through_is_kept_says_where_and_is_not_tried_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let locked = folder.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("inner.txt"), "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        text.contains("dux could not look through it for a worktree inside"),
        "{text}"
    );
    assert!(text.contains(&locked.display().to_string()), "{text}");
    assert!(locked.join("inner.txt").exists());
    assert_eq!(pending_rows(&engine), Vec::<String>::new());
    wait_for_marker_to_go(&folder);
}

/// The record decides, never the request: asking for the folder of an agent
/// whose folder the user chose refuses the whole delete and touches nothing.
#[test]
fn asking_to_delete_a_folder_the_user_chose_is_refused_and_nothing_is_deleted() {
    let (mut engine, _tmp) = test_engine();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("mine.txt"), "mine").unwrap();
    let session = sample_standalone_session("notes", &folder.path().to_string_lossy());
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);

    let outcome = delete(&mut engine, "notes", FolderOnDelete::Remove);
    let BeginDeleteSessionOutcome::Refused { message } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert!(
        message
            .to_string()
            .contains("dux only deletes folders it created"),
        "{message}"
    );
    assert!(
        engine.sessions.iter().any(|s| s.id == "notes"),
        "the agent stays"
    );
    assert!(folder.path().join("mine.txt").exists());
}

#[test]
fn asking_to_delete_the_folder_of_an_agent_in_a_worktree_is_refused() {
    let (mut engine, _tmp) = test_engine();
    engine.projects.push(sample_project("p1", "/tmp/p1"));
    let session = sample_session("s1", "p1", "feat");
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);
    let outcome = delete(&mut engine, "s1", FolderOnDelete::Remove);
    assert!(matches!(outcome, BeginDeleteSessionOutcome::Refused { .. }));
    assert!(engine.sessions.iter().any(|s| s.id == "s1"));
}

/// The folder waits for the agent's processes, and goes once the reaper has
/// seen the last of them exit.
#[test]
fn the_folder_waits_for_the_agents_process_to_exit() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .providers
        .insert(TabId::new("otter-slot"), spawn_cat(&folder));

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert_eq!(engine.pending_folder_removals.len(), 1);
    assert!(folder.exists(), "nothing is deleted while the agent runs");

    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.pending_folder_removals.is_empty() {
        let _ = engine.reap_terminating_ptys();
        assert!(Instant::now() < deadline, "the agent never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = folder_final(&engine);
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

#[test]
fn a_folder_replaced_since_dux_created_it_is_kept_and_said_so() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::rename(&folder, tmp.path().join("moved")).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("Kept the folder"), "{text}");
    assert!(
        text.contains(crate::agent_folders::MARKER_FILE_NAME),
        "{text}"
    );
    assert!(folder.join("theirs.txt").exists());
}

#[test]
fn a_folder_already_gone_says_nothing_was_deleted() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::remove_dir_all(&folder).unwrap();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("so nothing was deleted"), "{text}");
}

/// dux cannot know where a moved agents folder went, so it claims nothing
/// about the folder beyond its recorded path.
#[test]
fn a_folder_moved_away_is_not_called_gone() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::rename(tmp.path().join("agents"), tmp.path().join("moved")).unwrap();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(!text.contains("gone"), "{text}");
    assert!(
        text.contains("Nothing is at the path of the folder"),
        "{text}"
    );
    assert!(
        text.contains(
            "so nothing was deleted. A folder that was moved is still wherever it was moved to."
        ),
        "{text}"
    );
    assert!(!folder.exists());
    assert!(tmp.path().join("moved/otter").exists());
}

/// The wire's `delete_folder` reaches the engine, and a request that claims
/// a folder the record says the user chose is refused through the wire too.
#[test]
fn the_wire_flag_is_judged_by_the_record() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let chosen = tempfile::tempdir().unwrap();
    let session = sample_standalone_session("notes", &chosen.path().to_string_lossy());
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);

    let refused = delete_over_wire(&mut engine, "notes", Some(true));
    let refused_text = format!("{refused:?}");
    assert!(
        refused_text.contains("dux only deletes folders it created"),
        "{refused_text}"
    );
    assert!(chosen.path().exists());

    let _ = delete_over_wire(&mut engine, "otter", Some(true)).unwrap();
    let _ = folder_final(&engine);
    assert!(!folder.exists());
}

/// A delete that asks nobody about the folder leaves it to who made it: a
/// folder dux created goes with the agent.
#[test]
fn an_unasked_delete_deletes_the_folder_dux_created() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("a.md"), "x").unwrap();
    let outcome = delete(&mut engine, "otter", FolderOnDelete::Unasked);
    assert!(
        folder_fate_is(&outcome, &FolderFate::Deleting),
        "{outcome:?}"
    );
    let text = folder_final(&engine);
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

/// A delete that asks nobody keeps a folder the user chose, and is not refused.
#[test]
fn an_unasked_delete_keeps_a_folder_the_user_chose() {
    let (mut engine, _tmp) = test_engine();
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("mine.txt"), "mine").unwrap();
    let session = sample_standalone_session("notes", &folder.path().to_string_lossy());
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);
    let outcome = delete(&mut engine, "notes", FolderOnDelete::Unasked);
    assert!(
        folder_fate_is(&outcome, &FolderFate::KeptChosen),
        "{outcome:?}"
    );
    assert!(engine.pending_folder_removals.is_empty());
    assert!(folder.path().join("mine.txt").exists());
}

/// The wire with no folder answer, as the command line sends it without a
/// folder flag, deletes the folder dux created.
#[test]
fn the_wire_with_no_folder_answer_follows_who_made_the_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let _ = delete_over_wire(&mut engine, "otter", None).unwrap();
    let _ = folder_final(&engine);
    assert!(!folder.exists());
}

/// Another agent whose recorded folder reaches the deleted one through a
/// symbolic link still keeps it: the paths are compared resolved.
#[test]
fn a_folder_another_agent_reaches_through_a_link_is_kept() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let link = tmp.path().join("shortcut");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();
    let other: AgentSession = sample_standalone_session("other", &link.to_string_lossy());
    engine.sessions.push(other);
    // The folder probes are what learn that the link names the folder.
    for id in ["otter", "other"] {
        engine.spawn_folder_repo_probe(id);
    }
    let mut answered = 0;
    while answered < 2 {
        let event = engine
            .worker_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the probe answers");
        if matches!(
            event,
            WorkerEvent::FolderRepoStatusReady { probe: Some(_), .. }
        ) {
            answered += 1;
        }
        let _ = engine.process_worker_event(event);
    }

    let outcome = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert!(
        folder_fate_is(
            &outcome,
            &FolderFate::KeptShared {
                agent: "other-title".to_string()
            }
        ),
        "{outcome:?}"
    );
    assert!(folder.join("theirs.txt").exists());
}

/// Right after dux opens, before any probe of its own has answered, a delete
/// already knows that another agent reaches the folder through a link: its
/// first message keeps the folder and names that agent.
#[test]
fn a_delete_right_after_dux_opens_knows_the_agent_behind_a_link() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let folder = {
        let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
        let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
        let link = tmp.path().join("shortcut");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        let other = sample_standalone_session("other", &link.to_string_lossy());
        engine.session_store.create_session(&other).unwrap();
        engine.sessions.push(other);
        for id in ["otter", "other"] {
            engine.spawn_folder_repo_probe(id);
        }
        let mut answered = 0;
        while answered < 2 {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the probe answers");
            if matches!(
                event,
                WorkerEvent::FolderRepoStatusReady { probe: Some(_), .. }
            ) {
                answered += 1;
            }
            let _ = engine.process_worker_event(event);
        }
        folder
    };
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();

    crate::folder_wait::forget_learned_under(tmp.path());
    let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let outcome = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert!(
        folder_fate_is(
            &outcome,
            &FolderFate::KeptShared {
                agent: "other-title".to_string()
            }
        ),
        "{outcome:?}"
    );
    assert!(folder.join("theirs.txt").exists());
}

/// Renaming an agent whose folder dux created leaves the folder where it is,
/// and the record still says dux created it, also once read back from disk.
#[test]
fn renaming_keeps_the_folder_and_that_dux_created_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let _ = engine
        .apply_wire(crate::wire::WireCommand::RenameSession {
            session_id: "otter".to_string(),
            title: "badger".to_string(),
            rename_branch: false,
        })
        .unwrap();
    let session = engine.sessions.iter().find(|s| s.id == "otter").unwrap();
    assert_eq!(session.title.as_deref(), Some("badger"));
    assert_eq!(session.folder_path(), Some(folder.to_str().unwrap()));
    assert!(session.workspace.folder_created_by_dux());
    assert!(folder.is_dir());
    let stored = engine.session_store.load_sessions().unwrap();
    let stored = stored.iter().find(|s| s.id == "otter").unwrap();
    assert_eq!(stored.title.as_deref(), Some("badger"));
    assert!(stored.workspace.folder_created_by_dux());
}

/// A shell dux started elsewhere and `cd`'d into the folder keeps it: the
/// same working-directory check a worktree removal makes.
#[test]
fn a_process_dux_started_standing_in_the_folder_keeps_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("work.txt"), "keep").unwrap();
    let shell = Sleeper::start(&folder);
    engine
        .process_registry
        .register("a-terminal", shell.session(), tmp.path());

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("Kept the folder"), "{text}");
    assert!(text.contains("working in it"), "{text}");
    assert!(folder.join("work.txt").exists());
}

/// Any program working in the folder keeps it, whoever started it.
#[test]
fn a_program_dux_did_not_start_working_in_the_folder_keeps_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let _program = Sleeper::start(&folder);

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("is working in it"), "{text}");
    assert!(folder.is_dir());
}

/// An agent being created on the folder keeps it.
#[test]
fn an_agent_being_created_on_the_folder_keeps_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .worktree_ops()
        .hold_as(
            crate::worktree_ops::HoldOwner::CreateOp("op-1".to_string()),
            &folder,
            crate::worktree_ops::WorktreeOpKind::CreateAgent,
        )
        .expect("the create holds the folder");

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("an agent is being created in it"), "{text}");
    assert!(folder.is_dir());
}

/// A process the deleted agent left running in the background keeps the
/// folder: dux never ends a standalone agent's processes.
#[test]
fn a_process_the_agent_left_running_keeps_the_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let server = Sleeper::start(&folder);
    engine
        .process_registry
        .register_standalone("otter", server.session(), &folder);

    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("still running"), "{text}");
    assert!(folder.is_dir());
}

/// A record that cannot be deleted keeps the folder, and the agent stays
/// recorded with the folder it runs in.
#[test]
fn a_record_that_cannot_be_deleted_keeps_the_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    rusqlite::Connection::open(&engine.paths.sessions_db_path)
        .unwrap()
        .execute_batch(
            "create trigger refuse_session_delete before delete on agent_sessions \
             begin select raise(abort, 'disk is full'); end",
        )
        .unwrap();

    let outcome = engine.begin_delete_session_full(
        "otter",
        WorktreeOnDelete::Keep,
        &BranchDeleteRequest::from_legacy(None),
        FolderOnDelete::Remove,
    );
    assert!(matches!(outcome, BeginDeleteSessionOutcome::Inline { .. }));
    assert!(engine.finish_delete_session("otter").is_err());
    let _ = engine.reap_terminating_ptys();

    assert!(engine.pending_folder_removals.is_empty());
    assert_eq!(pending_rows(&engine), Vec::<String>::new());
    assert!(engine.sessions.iter().any(|s| s.id == "otter"));
    std::thread::sleep(Duration::from_millis(200));
    assert!(folder.is_dir(), "the folder stays with its agent");
    assert!(
        !engine.worktree_ops().is_being_removed(&folder),
        "the folder is free for the agent again"
    );
}

/// The removal is written down with the record's deletion, so a quit while
/// it waits for the agent's processes leaves it for the next start, which
/// finishes it and says so.
#[test]
fn a_removal_left_waiting_at_a_quit_is_finished_at_the_next_start() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .providers
        .insert(TabId::new("otter-slot"), spawn_cat(&folder));
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert_eq!(pending_rows(&engine), vec!["otter".to_string()]);
    assert!(folder.is_dir());

    // dux quits: what it held in memory is gone, and the agent's process
    // ends with it.
    engine.pending_folder_removals.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.terminating_ptys.is_empty() {
        let _ = engine.reap_terminating_ptys();
        assert!(Instant::now() < deadline, "the agent never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(folder.is_dir());

    // The next start, on the same database.
    let (mut next, _next_tmp) = test_engine();
    next.session_store =
        crate::storage::SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    next.paths.sessions_db_path = engine.paths.sessions_db_path.clone();
    next.resume_pending_folder_removals();
    let text = folder_final(&next);
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(
        text.contains("had not finished when it last quit"),
        "{text}"
    );
    assert!(!folder.exists());
    assert_eq!(pending_rows(&next), Vec::<String>::new());
}

/// A removal left at a quit whose folder sits on a drive that stopped
/// answering does not hold up the next start: dux says the folder did not
/// answer, keeps the removal, and finishes it once the folder answers. The
/// drive is a stand-in that holds dux's own question about the folder.
#[test]
fn a_removal_left_at_a_quit_waits_for_its_folder_to_answer_without_holding_up_the_start() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .providers
        .insert(TabId::new("otter-slot"), spawn_cat(&folder));
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    engine.pending_folder_removals.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.terminating_ptys.is_empty() {
        let _ = engine.reap_terminating_ptys();
        assert!(Instant::now() < deadline, "the agent never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (mut next, _next_tmp) = test_engine();
    next.session_store =
        crate::storage::SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    next.paths.sessions_db_path = engine.paths.sessions_db_path.clone();
    let silenced = crate::folder_wait::silence(&folder);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let start = std::thread::spawn(move || {
        next.normalize_restored_sessions();
        let _ = started_tx.send(());
        next
    });
    if started_rx.recv_timeout(Duration::from_secs(20)).is_err() {
        drop(silenced);
        let _ = start.join();
        panic!("the start waited for the folder that does not answer");
    }
    let mut next = start.join().expect("the start");
    assert!(folder.is_dir());
    assert_eq!(pending_rows(&next), vec!["otter".to_string()]);
    silenced.pass_the_wait();
    next.poll_start_folders();
    assert!(
        next.unsaid_notices()
            .iter()
            .any(|notice| notice.message.contains("did not answer")),
        "{:?}",
        next.unsaid_notices()
    );

    while next.worker_rx.try_recv().is_ok() {}
    drop(silenced);
    let deadline = Instant::now() + Duration::from_secs(10);
    while next.start_folders_wait_for_tests() {
        assert!(
            Instant::now() < deadline,
            "the folder's answer never landed"
        );
        next.poll_start_folders();
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = folder_final(&next);
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

/// A folder recorded with no mark is kept, with the reason.
#[test]
fn a_folder_recorded_without_a_mark_is_kept_and_said_so() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    if let AgentWorkspace::Folder(workspace) = &mut engine.sessions[0].workspace
        && let FolderOrigin::CreatedByDux(identity) = &mut workspace.origin
    {
        identity.mark = None;
    }
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("no mark on record"), "{text}");
    assert!(folder.is_dir());
}

/// The chip that names agent `other-title` as a name, not in quotes.
fn names_other(segments: &[crate::prose::ProseSegment]) -> bool {
    segments.contains(&crate::prose::ProseSegment::Name {
        name: "other-title".to_string(),
        quoted: false,
    })
}

/// A folder kept because another agent uses it names that agent as a name,
/// and never tells the person to delete it.
#[test]
fn a_folder_kept_for_another_agent_names_it_and_never_says_to_delete_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let other = sample_standalone_session("other", &folder.to_string_lossy());
    engine.session_store.upsert_session(&other).unwrap();
    engine.sessions.push(other);
    let status = delete_over_wire(&mut engine, "otter", Some(true))
        .expect("deleted")
        .status
        .expect("a status");
    assert!(
        names_other(status.segments.as_deref().unwrap_or_default()),
        "{status:?}"
    );
    assert!(!status.message.contains("elete that agent"), "{status:?}");
}

/// When only the removal's own last look finds another agent in the folder,
/// its message names that agent as a name and never says to delete it.
#[test]
fn the_removals_late_look_names_the_other_agent_and_never_says_to_delete_it() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    // Recorded after this run read its agents, so only the database has it.
    let other = sample_standalone_session("other", &folder.to_string_lossy());
    engine.session_store.upsert_session(&other).unwrap();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = folder_final(&engine);
    assert!(text.contains("Kept the folder"), "{text}");
    assert!(
        text.contains("Name { name: \"other-title\", quoted: false }"),
        "{text}"
    );
    assert!(!text.contains("elete that agent"), "{text}");
    assert!(!text.contains("Delete it yourself"), "{text}");
    assert!(
        text.contains("Name { name: \"otter-title\", quoted: false }"),
        "{text}"
    );
    assert!(!text.contains("quoted: true"), "{text}");
    assert!(folder.is_dir());
}

/// Run `work` on a thread of its own and wait for it; when it has not ended
/// within 20 seconds, let the drives answer again so it can, and fail with `what`.
fn ends_while_drives_are_silent<T: Send + 'static>(
    silenced: &mut Vec<crate::folder_wait::Silenced>,
    what: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let answer = work();
        let _ = done_tx.send(());
        answer
    });
    if done_rx.recv_timeout(Duration::from_secs(20)).is_err() {
        silenced.clear();
        let _ = worker.join();
        panic!("{what}");
    }
    worker.join().expect("the work ends")
}

/// The final the folder removal of `id` ends on, as text, read past the
/// messages the start raised.
fn final_of(engine: &Engine, id: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(WorkerEvent::StatusOpCompleted { resolved }) =
            engine.worker_rx.recv_timeout(Duration::from_millis(50))
        {
            let text = format!("{resolved:?}");
            if text.contains(id) {
                return text;
            }
        }
        assert!(Instant::now() < deadline, "the folder removal never ended");
    }
}

/// A standalone agent `id` whose folder, `root/id`, sits on a drive that
/// stopped answering after dux had learned where the folder leads.
fn agent_on_a_silent_drive(
    engine: &mut Engine,
    id: &str,
    root: &Path,
) -> (PathBuf, crate::folder_wait::Silenced) {
    let folder = root.join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let session = sample_standalone_session(id, &folder.to_string_lossy());
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);
    assert!(crate::folder_wait::place_now(&folder).is_some());
    (folder.clone(), crate::folder_wait::silence(&folder))
}

/// One agent's folder sits on a drive that stopped answering when dux starts;
/// deleting another agent with the folder dux created for it goes on and
/// deletes that folder. The drive is a stand-in that holds every look dux
/// takes at the folder, not a mount.
#[test]
fn deleting_an_agent_goes_on_while_another_agents_folder_does_not_answer() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let (_, silenced) = agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"));
    let mut silenced = vec![silenced];
    let engine = ends_while_drives_are_silent(&mut silenced, "the start waited", move || {
        engine.normalize_restored_sessions();
        engine
    });
    let engine = ends_while_drives_are_silent(
        &mut silenced,
        "deleting the other agent waited for the folder that does not answer",
        move || {
            let mut engine = engine;
            let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
            engine
        },
    );
    let text = final_of(&engine, "otter");
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

/// A deletion the last run left unfinished, with nothing on the drive that
/// stopped answering, is finished at the next start while that drive stays
/// silent. The drive is a stand-in that holds every look dux takes at the
/// folder, not a mount.
#[test]
fn a_removal_left_at_a_quit_goes_ahead_while_another_agents_folder_does_not_answer() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .providers
        .insert(TabId::new("otter-slot"), spawn_cat(&folder));
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    engine.pending_folder_removals.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.terminating_ptys.is_empty() {
        let _ = engine.reap_terminating_ptys();
        assert!(Instant::now() < deadline, "the agent never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (mut next, _next_tmp) = test_engine();
    next.session_store =
        crate::storage::SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    next.paths.sessions_db_path = engine.paths.sessions_db_path.clone();
    let (_, silenced) = agent_on_a_silent_drive(&mut next, "far", &tmp.path().join("drive"));
    let mut silenced = vec![silenced];
    let next = ends_while_drives_are_silent(&mut silenced, "the start waited", move || {
        next.normalize_restored_sessions();
        next
    });
    let text = final_of(&next, "otter");
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
    assert_eq!(pending_rows(&next), Vec::<String>::new());
    drop(silenced);
}

/// Whether dux had learned where a folder leads before its drive died.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Learned {
    Yes,
    Never,
}

/// Delete the agent whose folder dux created while the agent "other" works in
/// `root/shortcut`, a link to `target` whose drive dies, with dux running, just
/// before the delete; answers the deletion's final and whether the folder is there.
fn delete_beside_a_silent_shortcut(
    learned: Learned,
    target: impl FnOnce(&Path, &Path) -> PathBuf,
) -> (String, bool) {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();
    let link = tmp.path().join("shortcut");
    std::os::unix::fs::symlink(target(tmp.path(), &folder), &link).unwrap();
    let other = sample_standalone_session("other", &link.to_string_lossy());
    engine.session_store.upsert_session(&other).unwrap();
    engine.sessions.push(other);
    if learned == Learned::Yes {
        assert!(crate::folder_wait::place_now(&link).is_some());
    }
    let dead = crate::folder_wait::silence(&link);
    // The delete's own look begins the wait, which then passes.
    let _waiting = crate::folder_wait::look(&link);
    dead.pass_the_wait();
    let began = Instant::now();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "the key press waited for the drive"
    );
    let text = final_of(&engine, "otter");
    (text, folder.join("theirs.txt").exists())
}

/// A drive dies while dux runs. An agent dux last knew to work, through a link,
/// inside the folder being deleted keeps that folder, and the person is told
/// which folder did not answer and what to do.
#[test]
fn a_folder_an_agent_reached_through_a_silent_link_is_kept_and_said_so() {
    let (mut engine, tmp) = test_engine();
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let link = tmp.path().join("shortcut");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    let other = sample_standalone_session("other", &link.to_string_lossy());
    engine.session_store.upsert_session(&other).unwrap();
    engine.sessions.push(other);
    for known in [&folder, &link] {
        assert!(crate::folder_wait::place_now(known).is_some());
    }
    let dead = crate::folder_wait::silence(&link);
    let _waiting = crate::folder_wait::look(&link);
    dead.pass_the_wait();
    // The link is silent, and so is the folder it leads to; only the rule that
    // reads what dux last knew is asked here, as the engine's thread asks it.
    let refused = engine
        .destructive_check(&folder)
        .refused_now_prose("delete")
        .expect("the delete is refused")
        .plain();
    for said in [
        "shortcut",
        "did not answer",
        "lead inside it",
        "network share",
    ] {
        assert!(refused.contains(said), "{said}: {refused}");
    }
}

/// A drive dies while dux runs: an agent there that dux knows to work elsewhere
/// holds no deletion up, and one dux never learned about keeps the files.
#[test]
fn what_dux_last_knew_of_a_silent_folder_decides_a_deletion() {
    let elsewhere = |root: &Path, _: &Path| {
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        elsewhere
    };
    let (text, kept) = delete_beside_a_silent_shortcut(Learned::Yes, elsewhere);
    assert!(!kept, "{text}");
    assert!(text.contains("Deleted the folder"), "{text}");

    let (text, kept) = delete_beside_a_silent_shortcut(Learned::Never, elsewhere);
    assert!(kept, "{text}");
    for said in [
        "shortcut",
        "never learned",
        "network share",
        "make sure it does not lead into this folder",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    for unsaid in ["try again", "Delete it yourself if"] {
        assert!(!text.contains(unsaid), "{unsaid}: {text}");
    }
}

/// Deleting an agent whose own folder is on the dead drive ends with an answer
/// that says so, and its files stay.
#[test]
fn deleting_an_agent_on_the_dead_drive_ends_with_an_answer() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();
    let dead = crate::folder_wait::silence(&folder);
    let _waiting = crate::folder_wait::look(&folder);
    dead.pass_the_wait();
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = final_of(&engine, "otter");
    assert!(text.contains("Kept the folder"), "{text}");
    assert!(text.contains("did not answer"), "{text}");
    assert!(text.contains("network share"), "{text}");
    assert!(text.contains("then delete it yourself"), "{text}");
    assert!(!text.contains("try again"), "the agent is gone: {text}");
    assert!(folder.join("theirs.txt").exists());
}

/// The drive of the folder being deleted dies while the deletion waits for
/// it: the deletion ends with what its own look found, that nothing was
/// deleted, and no second message follows once the drive answers again.
#[test]
fn a_drive_that_dies_during_a_deletion_ends_it_with_one_true_answer() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    std::fs::write(folder.join("theirs.txt"), "keep").unwrap();
    let dead = crate::folder_wait::silence(&folder);
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::folder_wait::looks_waiting_at(&folder) == 0 {
        assert!(Instant::now() < deadline, "the deletion never looked");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(600));
    dead.pass_the_wait();
    let text = final_of(&engine, "otter");
    drop(dead);
    assert!(text.contains("Kept the folder"), "{text}");
    assert!(!text.contains("only part"), "nothing was deleted: {text}");
    let later = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < later {
        if let Ok(WorkerEvent::PollerStatus(status)) =
            engine.worker_rx.recv_timeout(Duration::from_millis(50))
        {
            assert!(!status.message.contains("otter"), "{status:?}");
        }
    }
    assert!(folder.join("theirs.txt").exists());
}

/// A delete in the Changes pane whose own folder has gone silent is refused
/// when the worker clears it, with a sentence that says what to do.
#[test]
fn a_changes_pane_delete_on_a_silent_folder_is_refused_and_says_what_to_do() {
    let (engine, tmp) = test_engine();
    let target = tmp.path().join("work").join("scratch");
    std::fs::create_dir_all(&target).unwrap();
    let claim = engine
        .worktree_ops()
        .claim_for_destructive_within(&target, Duration::ZERO)
        .expect("claimed");
    let check = engine.destructive_check(&target);
    let silenced = crate::folder_wait::silence(&target);
    let _waiting = crate::folder_wait::look(&target);
    silenced.pass_the_wait();
    let refused = check
        .clear_prose(&[&claim], "delete")
        .expect_err("refused")
        .plain();
    drop(silenced);
    assert!(refused.contains("did not answer"), "{refused}");
    assert!(refused.contains("network share"), "{refused}");
    assert!(target.exists());
}

/// A delete in the Changes pane runs while its drive dies: it ends with a
/// sentence that names the folder and what to do, never a wait without end,
/// and says how it ended once the drive answers.
#[test]
fn a_changes_pane_delete_whose_drive_dies_ends_and_says_later_how() {
    let (engine, tmp) = test_engine();
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(folder.join("scratch")).unwrap();
    let target = folder.join("scratch");
    let check = engine.destructive_check(&target);
    let silenced = crate::folder_wait::silence(&folder);
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ended = check.unless_silent(crate::folder_wait::Doing::Deleting, None, move || {
            // Stands in for a delete stuck on the drive.
            let _ = release_rx.recv();
            Ok::<(), String>(())
        });
        let _ = done_tx.send(ended);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::folder_wait::looks_waiting_at(&folder) == 0 {
        assert!(
            Instant::now() < deadline,
            "the delete never looked at its folder"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    silenced.pass_the_wait();
    let ended = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the delete ended");
    let said = ended.expect_err("the drive died").plain();
    assert!(said.contains("stopped answering"), "{said}");
    assert!(said.contains("network share"), "{said}");
    drop(silenced);
    let _ = release_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "how it ended was never said");
        if let Ok(WorkerEvent::PollerStatus(status)) =
            engine.worker_rx.recv_timeout(Duration::from_millis(50))
            && status.message.contains("finished deleting")
        {
            break;
        }
    }
}

/// A delete dux stopped waiting for that then panics is said too, since dux
/// said it would tell how the delete ended.
#[test]
fn a_changes_pane_delete_that_panics_after_dux_gave_up_says_so() {
    let (engine, tmp) = test_engine();
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(folder.join("scratch")).unwrap();
    let check = engine.destructive_check(&folder.join("scratch"));
    let silenced = crate::folder_wait::silence(&folder);
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ended = check.unless_silent(
            crate::folder_wait::Doing::Deleting,
            None,
            move || -> Result<(), String> {
                let _ = release_rx.recv();
                panic!("the delete broke inside dux")
            },
        );
        let _ = done_tx.send(ended);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::folder_wait::looks_waiting_at(&folder) == 0 {
        assert!(Instant::now() < deadline, "the delete never looked");
        std::thread::sleep(Duration::from_millis(20));
    }
    silenced.pass_the_wait();
    let ended = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the delete ended");
    assert!(ended.is_err(), "the drive died");
    drop(silenced);
    let _ = release_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(10);
    let said = loop {
        assert!(Instant::now() < deadline, "how it ended was never said");
        if let Ok(WorkerEvent::PollerStatus(status)) =
            engine.worker_rx.recv_timeout(Duration::from_millis(50))
        {
            break status.message;
        }
    };
    assert!(said.contains("failed inside dux"), "{said}");
}

/// A program working in a folder on a drive that stopped answering does not
/// hold up deleting a folder elsewhere: dux compares the folder each program
/// works in as the system reports it, without looking at the drive. The drive
/// is a stand-in that holds every look dux takes at the folder, not a mount.
#[test]
fn a_program_on_a_drive_that_does_not_answer_does_not_hold_up_a_deletion() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    let far = tmp.path().join("drive").join("far");
    std::fs::create_dir_all(&far).unwrap();
    let _program = Sleeper::start(&far);
    let mut silenced = vec![crate::folder_wait::silence(&far)];
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    let text = ends_while_drives_are_silent(
        &mut silenced,
        "the deletion waited for the folder a program works in",
        move || final_of(&engine, "otter"),
    );
    assert!(text.contains("Deleted the folder"), "{text}");
    assert!(!folder.exists());
}

/// The tick that hands the start's late answers to the engine never waits for
/// a folder: not after an agent's folder answers, while the folder of a
/// deletion left at a quit still does not. The drives are stand-ins that hold
/// every look dux takes at the folders, not mounts.
#[test]
fn the_ticks_look_at_the_start_folders_never_waits_for_a_folder() {
    let (mut engine, tmp) = test_engine();
    let folder = created_agent(&mut engine, "otter", &tmp.path().join("agents"));
    engine
        .providers
        .insert(TabId::new("otter-slot"), spawn_cat(&folder));
    let _ = delete(&mut engine, "otter", FolderOnDelete::Remove);
    engine.pending_folder_removals.clear();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine.terminating_ptys.is_empty() {
        let _ = engine.reap_terminating_ptys();
        assert!(Instant::now() < deadline, "the agent never reaped");
        std::thread::sleep(Duration::from_millis(20));
    }

    let (mut next, _next_tmp) = test_engine();
    next.session_store =
        crate::storage::SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    next.paths.sessions_db_path = engine.paths.sessions_db_path.clone();
    let (_, far) = agent_on_a_silent_drive(&mut next, "far", &tmp.path().join("drive"));
    let removal = crate::folder_wait::silence(&folder);
    let mut silenced = vec![removal];
    let mut next = ends_while_drives_are_silent(&mut silenced, "the start waited", move || {
        next.normalize_restored_sessions();
        next
    });
    drop(far);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut after_the_agent = 0;
    while after_the_agent < 5 {
        let started = Instant::now();
        next.poll_start_folders();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "a tick waited {:?}",
            started.elapsed()
        );
        while let Ok(event) = next.worker_rx.try_recv() {
            let _ = next.process_worker_event(event);
        }
        if !next.awaits_agent_start_folder("far") {
            after_the_agent += 1;
        }
        assert!(
            Instant::now() < deadline,
            "the agent's folder never answered"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(folder.is_dir());
    drop(silenced);
}
