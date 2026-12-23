//! Once a branch-sync pass or a look found a folder other than the one dux made at a managed
//! agent's worktree, that folder is out of reach as a gone one is: nothing dux does for the
//! agent reads or writes there, each action refusing with a sentence saying dux cannot confirm
//! the folder is the one it made, and the Changes pane says so rather than reading it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::test_support::{agent_worktree, repo, sample_project, test_engine};
use crate::engine::{Command, Engine};
use crate::wire::WireCommand;
use crate::worker::{PullTarget, WorkerEvent};

/// What `git` prints in `dir`.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::test_support::git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// What every refusal says.
const CANNOT_CONFIRM: &str = "cannot confirm the folder at";

/// Hands the engine every event its workers send until one `matches`.
fn pump_until(engine: &mut Engine, matches: impl Fn(&WorkerEvent) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let hit = matches(&event);
        let _ = engine.process_worker_event(event);
        if hit {
            return;
        }
    }
    panic!("the expected worker event never arrived");
}

/// Runs branch-sync passes over `engine`'s agents until one reports what it found, and stops
/// the loop.
fn one_pass(engine: &mut Engine) {
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine
        .branch_sync_interval_secs
        .store(1, std::sync::atomic::Ordering::Relaxed);
    engine.update_branch_sync_sessions();
    engine.spawn_branch_sync_worker();
    pump_until(engine, |event| {
        matches!(event, WorkerEvent::BranchSyncReady(_))
    });
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);
}

/// An engine with project `p1` and agent `s-agent` whose worktree the person removed and
/// replaced with one of their own on branch `mine`, with a file untracked, one staged and one
/// changed, which a branch-sync pass has found.
fn replaced() -> (Engine, crate::test_scratch::ScratchDir, PathBuf, PathBuf) {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let real = tmp.path().canonicalize().unwrap();
    let worktree = agent_worktree(&mut engine, &real, &repo, "agent");
    for session in &engine.sessions {
        engine.session_store.create_session(session).unwrap();
    }
    git(
        &repo,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            worktree.to_str().unwrap(),
        ],
    );
    std::fs::write(worktree.join("untracked.txt"), "the person's\n").unwrap();
    std::fs::write(worktree.join("staged.txt"), "staged\n").unwrap();
    git(&worktree, &["add", "staged.txt"]);
    std::fs::write(worktree.join("f.txt"), "changed by the person\n").unwrap();
    one_pass(&mut engine);
    (engine, tmp, repo, worktree)
}

/// Everything in the person's worktree a write would change.
fn untouched(repo: &Path, worktree: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(worktree.join(name)).unwrap_or_default();
    let mut entries: Vec<String> = std::fs::read_dir(worktree)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    vec![
        git(worktree, &["rev-parse", "HEAD"]),
        git(
            worktree,
            &["status", "--porcelain=v1", "--untracked-files=all"],
        ),
        git(repo, &["for-each-ref"]),
        git(repo, &["worktree", "list", "--porcelain"]),
        read("untracked.txt"),
        read("staged.txt"),
        read("f.txt"),
        entries.join(" "),
    ]
}

/// Applies `command` and waits for what its work said when it ended.
fn said_by(engine: &mut Engine, command: Command) -> String {
    let _ = engine.apply(command);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let said = match &event {
            WorkerEvent::StatusOpCompleted { resolved } => Some(format!("{resolved:?}")),
            WorkerEvent::PullCompleted { status, .. } => Some(format!("{status:?}")),
            _ => None,
        };
        let _ = engine.process_worker_event(event);
        if let Some(said) = said {
            return said;
        }
    }
    panic!("the command's work never ended");
}

/// What `command` answered at once, refused or not.
fn answered(engine: &mut Engine, command: WireCommand) -> String {
    match engine.apply_wire(command) {
        Err(err) => format!("{err:#}"),
        Ok(outcome) => format!("{outcome:?}"),
    }
}

/// `act` refuses, saying dux cannot confirm the folder is the one it made, and leaves the
/// person's worktree as it was.
fn refused(act: impl FnOnce(&mut Engine, &Path) -> String) {
    let (mut engine, _tmp, repo, worktree) = replaced();
    let before = untouched(&repo, &worktree);

    let said = act(&mut engine, &worktree);

    assert!(said.contains(CANNOT_CONFIRM), "{said}");
    assert_eq!(untouched(&repo, &worktree), before, "{said}");
}

#[test]
fn a_stage_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::StageFile {
                worktree_path: worktree.to_path_buf(),
                path: "untracked.txt".to_string(),
            },
        )
    });
}

#[test]
fn an_unstage_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::UnstageFile {
                worktree_path: worktree.to_path_buf(),
                path: "staged.txt".to_string(),
            },
        )
    });
}

#[test]
fn a_commit_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::CommitChanges {
                worktree_path: worktree.to_path_buf(),
                message: "into the person's worktree".to_string(),
                success_message: "Committed.".to_string(),
            },
        )
    });
}

#[test]
fn a_discard_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::DiscardFileLive {
                worktree_path: worktree.to_path_buf(),
                path: "f.txt".to_string(),
            },
        )
    });
}

#[test]
fn a_push_from_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::Push {
                worktree_path: worktree.to_path_buf(),
            },
        )
    });
}

#[test]
fn a_pull_into_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::Pull {
                repo_path: worktree.to_path_buf(),
                target: PullTarget::Session,
                busy_message: "Pulling".to_string().into(),
                already_running_message: "Already pulling".to_string().into(),
            },
        )
    });
}

#[test]
fn a_startup_command_rerun_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        engine.projects[0].startup_command = Some("touch rerun.txt".to_string());
        let said = answered(
            engine,
            WireCommand::RerunStartupCommand {
                session_id: "s-agent".to_string(),
            },
        );
        assert!(!worktree.join("rerun.txt").exists(), "{said}");
        said
    });
}

#[test]
fn a_terminal_for_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let opened = engine.create_companion_terminal("s-agent", 24, 80);
        assert!(engine.companion_terminals.is_empty(), "{opened:?}");
        format!("{:#}", opened.expect_err("the terminal is refused"))
    });
}

/// A new tab for the agent is refused before its row is written.
#[test]
fn a_new_tab_for_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        let tabs = engine.session_store.count_agent_tabs("s-agent").unwrap();
        let added = engine.create_tab(
            "s-agent",
            crate::model::ProviderKind::new("claude"),
            (24, 80),
        );
        assert_eq!(
            engine.session_store.count_agent_tabs("s-agent").unwrap(),
            tabs,
            "{added:?}"
        );
        assert!(engine.providers.is_empty(), "{added:?}");
        format!("{:#}", added.expect_err("the tab is refused"))
    });
}

/// Starting the agent's provider, as the browser's start and the terminal UI's reconnect ask,
/// is refused.
#[test]
fn starting_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        let said = answered(
            engine,
            WireCommand::ReconnectSession {
                session_id: "s-agent".to_string(),
                force: false,
            },
        );
        assert!(engine.providers.is_empty(), "{said}");
        said
    });
}

/// A restart, which starts the provider afresh, is refused.
#[test]
fn restarting_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        let said = answered(
            engine,
            WireCommand::ReconnectSession {
                session_id: "s-agent".to_string(),
                force: true,
            },
        );
        assert!(engine.providers.is_empty(), "{said}");
        said
    });
}

/// A fork, which would copy the person's changes into a new worktree, is refused and makes
/// nothing.
#[test]
fn a_fork_of_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, worktree| {
        let said = answered(
            engine,
            WireCommand::ForkSession {
                session_id: "s-agent".to_string(),
                name: "forked".to_string(),
            },
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while engine.is_in_flight(&crate::engine::InFlightKey::CreateAgent) {
            assert!(Instant::now() < deadline, "the fork never ended: {said}");
            if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
                let _ = engine.process_worker_event(event);
            }
        }
        let forked = worktree.with_file_name("forked");
        assert!(!forked.exists(), "{said}");
        assert_eq!(engine.sessions.len(), 1, "{said}");
        said
    });
}

/// Renaming the agent with its branch, which runs git in its folder, is refused, and its name
/// stays.
#[test]
fn renaming_the_branch_of_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        let title = engine.sessions[0].title.clone();
        let said = answered(
            engine,
            WireCommand::RenameSession {
                session_id: "s-agent".to_string(),
                title: "renamed".to_string(),
                rename_branch: true,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let key = crate::engine::InFlightKey::BranchRename("s-agent".to_string());
        while engine.is_in_flight(&key) {
            assert!(Instant::now() < deadline, "the rename never ended: {said}");
            if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
                let _ = engine.process_worker_event(event);
            }
        }
        assert_eq!(engine.sessions[0].title, title, "{said}");
        said
    });
}

/// The read of the repository the agent's checkout names, which the pull-request search and
/// discovery go by, runs no git in the person's folder.
#[test]
fn the_repository_of_a_replaced_worktree_is_not_read() {
    let (mut engine, _tmp, repo, _worktree) = replaced();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/person/theirs.git",
        ],
    );

    engine.spawn_checkout_repository_read("s-agent");

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            assert!(
                !matches!(event, WorkerEvent::CheckoutRepositoryRead { .. }),
                "{event:?}"
            );
            let _ = engine.process_worker_event(event);
        }
    }
    assert!(engine.search_repository("s-agent").is_none());
}

/// The Changes pane of a replaced worktree reads nothing there, as for a gone one, and says
/// why: its gate gives no git check, and the watch points at nothing.
#[test]
fn the_changes_pane_of_a_replaced_worktree_reads_nothing_and_says_why() {
    let (mut engine, _tmp, _repo, worktree) = replaced();

    let access = engine.session_git_access("s-agent").expect("a known agent");
    let watched = engine.set_watched_session(Some("s-agent"));

    assert!(!access.changes_panel_works(), "{access:?}");
    assert!(access.folder_check().is_none(), "{access:?}");
    assert!(!access.mutations_allowed(), "{access:?}");
    assert_eq!(access.directory(), worktree);
    let reason = access.quiet_reason_prose().expect("a reason").plain();
    assert!(reason.contains(CANNOT_CONFIRM), "{reason}");
    assert_eq!(watched, None);
}

/// A start learns from the records which agents' worktrees an earlier look found replaced.
#[test]
fn a_start_learns_a_replaced_worktree_from_the_records() {
    let (mut engine, _tmp, repo, worktree) = replaced();
    let before = untouched(&repo, &worktree);
    engine.replaced_worktrees.clear();

    engine.normalize_restored_sessions();

    let refused = engine.create_companion_terminal("s-agent", 24, 80);
    let said = format!("{:#}", refused.expect_err("the terminal is refused"));
    assert!(said.contains(CANNOT_CONFIRM), "{said}");
    assert_eq!(untouched(&repo, &worktree), before);
}

/// Whether the agent's folder is in reach, which the terminal UI asks as it draws and the
/// browser's workspace as it is built, is answered from memory: with every read of the session
/// database refused, the answers still say the worktree is replaced, and nothing was read.
#[test]
fn whether_a_replaced_worktree_is_in_reach_is_answered_without_the_database() {
    let (engine, _tmp, _repo, _worktree) = replaced();
    let reads = engine.session_store.refuse_every_read_for_tests();

    let access = engine.session_git_access("s-agent").expect("a known agent");
    let view = engine.session_view("s-agent").expect("the agent's view");
    let recreate = engine.recreate_working_copy_inputs("s-agent");

    let reason = access.quiet_reason_prose().expect("a reason").plain();
    assert!(reason.contains(CANNOT_CONFIRM), "{reason}");
    let view = serde_json::to_value(&view).unwrap();
    assert!(
        view["workspace"]["quiet_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(CANNOT_CONFIRM)),
        "{view}"
    );
    assert!(recreate.is_none());
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// A deleted agent is forgotten as one whose worktree was found replaced, so an agent that
/// later has its id inherits nothing of it.
#[test]
fn a_deleted_agent_is_forgotten_as_one_whose_worktree_was_replaced() {
    let (mut engine, _tmp, _repo, _worktree) = replaced();
    assert!(engine.worktree_replaced("s-agent"));

    engine.finish_delete_session("s-agent").unwrap();

    assert!(!engine.worktree_replaced("s-agent"));
}

/// A branch rename whose agent's worktree folder, by the time its work runs, is a plain folder
/// inside another repository runs no git there: git would walk up from it and rename that
/// repository's branch of the same name.
#[test]
fn a_branch_rename_runs_no_git_in_a_folder_that_is_not_the_agents_worktree() {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let real = tmp.path().canonicalize().unwrap();
    let worktree = agent_worktree(&mut engine, &real, &repo, "agent");
    for session in &engine.sessions {
        engine.session_store.create_session(session).unwrap();
    }
    git(
        &repo,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    let outer = worktree.parent().unwrap();
    git(outer, &["init", "-q", "-b", "agent"]);
    git(
        outer,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "outer",
        ],
    );
    std::fs::create_dir(&worktree).unwrap();
    let before = git(outer, &["for-each-ref", "--format=%(refname)"]);

    let said = answered(
        &mut engine,
        WireCommand::RenameSession {
            session_id: "s-agent".to_string(),
            title: "renamed".to_string(),
            rename_branch: true,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let key = crate::engine::InFlightKey::BranchRename("s-agent".to_string());
    while engine.is_in_flight(&key) {
        assert!(Instant::now() < deadline, "the rename never ended: {said}");
        if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            let _ = engine.process_worker_event(event);
        }
    }

    assert_eq!(
        git(outer, &["for-each-ref", "--format=%(refname)"]),
        before,
        "{said}"
    );
}

/// The chokepoint every branch git action resolves an agent's workspace through refuses a
/// worktree dux cannot confirm it made, in the same words as each action.
#[test]
fn the_chokepoint_refuses_a_replaced_worktree() {
    let (engine, _tmp, _repo, _worktree) = replaced();

    let refused = engine
        .branch_git_workspace("s-agent", "push", "")
        .map(|worktree| worktree.worktree_path.to_string());

    let said = format!("{:#}", refused.expect_err("the chokepoint refuses"));
    assert!(said.contains(CANNOT_CONFIRM), "{said}");
}

/// The delete dialog of an agent whose worktree was replaced says, in one sentence with the
/// folder as a name chip, that dux does not look in that folder and that deleting the agent
/// leaves it as it is.
#[test]
fn the_delete_dialog_says_it_does_not_look_in_a_replaced_worktree() {
    let (engine, _tmp, _repo, worktree) = replaced();
    let inputs = engine
        .branch_delete_inputs("s-agent")
        .expect("the dialog's inputs");

    let offer = crate::branch_history::delete_branch_offer(&inputs);

    let line = crate::delete_agent_prose::worktree_files_prose("agent", &offer.uncommitted_files)
        .expect("the dialog says why nothing is counted");
    let folder = crate::home_path::shorten_home(&worktree);
    assert_eq!(
        line.plain(),
        format!(
            "dux does not look in the folder at {folder} because it cannot confirm it is the \
             one it made, and deleting the agent leaves that folder as it is."
        )
    );
    assert!(
        line.segments().iter().any(|segment| matches!(
            segment,
            crate::prose::ProseSegment::Name { name, .. } if *name == folder
        )),
        "{line:?}"
    );
}
