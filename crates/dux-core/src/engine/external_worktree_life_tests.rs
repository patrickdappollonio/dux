//! The life of an agent in a git worktree the person made, end to end on a
//! real repository with a bare origin, through the engine's own commands: from
//! the project's worktree listing to the project's deletion.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::test_support::{sample_project, test_engine};
use crate::engine::{Command, Engine, EventReaction, StatusUpdate};
use crate::statusline::StatusTone;
use crate::wire::WireCommand;
use crate::worker::WorkerEvent;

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
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// What `git` prints in `dir`, or an empty string when it fails.
fn git_or_empty(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::test_support::git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Every status a reaction carries.
fn statuses(reaction: &EventReaction) -> Vec<StatusUpdate> {
    match reaction {
        EventReaction::Status(status) => vec![status.clone()],
        EventReaction::Multi(all) => all.iter().flat_map(statuses).collect(),
        _ => Vec::new(),
    }
}

/// Process worker events until `done` holds for one, failing after 30
/// seconds; every status the processed events raised, in order.
fn pump_until(
    engine: &mut Engine,
    mut done: impl FnMut(&WorkerEvent) -> bool,
) -> Vec<StatusUpdate> {
    let mut said = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let finished = done(&event);
        said.extend(statuses(&engine.process_worker_event(event)));
        if finished {
            return said;
        }
    }
    panic!("the awaited worker event never came");
}

/// The last status in `said` that is not a busy one.
fn final_of(said: &[StatusUpdate]) -> &StatusUpdate {
    said.iter()
        .rev()
        .find(|status| status.tone != StatusTone::Busy)
        .unwrap_or_else(|| panic!("no final among {said:?}"))
}

fn is_status_final(event: &WorkerEvent) -> bool {
    matches!(event, WorkerEvent::StatusOpCompleted { .. })
}

/// What git records of the repository and of the person's worktree: the
/// worktrees it lists, every branch with its tip, and the worktree's files
/// with their state.
fn repository_state(repo: &Path, worktree: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(worktree)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    vec![
        git(repo, &["worktree", "list", "--porcelain"]),
        git(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
            ],
        ),
        files.join(","),
        git(worktree, &["status", "--porcelain=v1"]),
    ]
}

/// The person's worktree at `worktree` on `branch` is still there: its folder,
/// its files, its registration with git and its branch.
fn assert_intact(repo: &Path, worktree: &Path, branch: &str, file: &str) {
    assert!(
        worktree.join(file).is_file(),
        "{} lost {file}",
        worktree.display()
    );
    let listed = git(repo, &["worktree", "list", "--porcelain"]);
    assert!(
        listed
            .lines()
            .any(|line| line == format!("worktree {}", worktree.display())),
        "git no longer lists {}:\n{listed}",
        worktree.display()
    );
    let tip = git_or_empty(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    );
    assert!(!tip.is_empty(), "the branch {branch} is gone");
}

/// A git worktree the person adds by hand at `at`, outside dux's folder, on a
/// new branch `branch`.
fn add_persons_worktree(repo: &Path, at: &Path, branch: &str) -> PathBuf {
    git(
        repo,
        &["worktree", "add", "-q", "-b", branch, at.to_str().unwrap()],
    );
    std::fs::canonicalize(at).unwrap()
}

/// Create an agent named `name` in the person's worktree at `worktree`
/// through the command the browser and the command line send; the launch's
/// request and every status the create raised.
fn create_in(
    engine: &mut Engine,
    worktree: &Path,
    name: &str,
) -> (crate::worker::AgentLaunchRequest, Vec<StatusUpdate>) {
    engine
        .apply_wire(WireCommand::CreateAgentFromWorktree {
            project_id: "p1".to_string(),
            worktree_path: worktree.to_string_lossy().into_owned(),
            name: name.to_string(),
            checked: None,
        })
        .expect("the create dispatches");
    let mut request = None;
    let said = pump_until(engine, |event| match event {
        WorkerEvent::AgentLaunchReady(ready) => {
            request = Some(ready.request.clone());
            true
        }
        WorkerEvent::AgentLaunchFailed(failed) => panic!("the launch failed: {}", failed.message),
        WorkerEvent::CreateAgentFailed { message, .. } => panic!("the create failed: {message}"),
        _ => false,
    });
    (request.expect("the launch ran"), said)
}

/// The id of the agent working in `worktree`.
fn agent_in(engine: &Engine, worktree: &Path) -> String {
    engine
        .sessions
        .iter()
        .find(|session| Path::new(session.directory()) == worktree)
        .map(|session| session.id.clone())
        .expect("an agent works there")
}

/// Run the engine's probe of agent `id`'s folder and apply its verdict.
fn probe(engine: &mut Engine, id: &str) -> crate::git::FolderRepoStatus {
    engine.spawn_folder_repo_probe(id);
    let _ = pump_until(
        engine,
        |event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, probe: Some(_), .. } if session_id == id),
    );
    engine.folder_repo_status(id)
}

/// A project's repository with a bare origin, a worktree the person added by
/// hand outside dux's folder on branch `mine`, and an engine holding the
/// project, which has a startup command and an environment of its own.
struct Life {
    root: crate::test_scratch::ScratchDir,
    repo: PathBuf,
    origin: PathBuf,
    mine: PathBuf,
    engine: Engine,
    _scratch: crate::test_scratch::ScratchDir,
}

impl Life {
    fn new() -> Self {
        let root = crate::test_scratch::ScratchDir::new();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let origin = root.path().join("origin.git");
        git(
            root.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "origin", "main"]);
        let mine = add_persons_worktree(&repo, &root.path().join("elsewhere").join("mine"), "mine");
        std::fs::write(mine.join("notes.txt"), "my own work\n").unwrap();
        let (mut engine, scratch) = test_engine();
        let mut project = sample_project("p1", &repo.to_string_lossy());
        project.name = "demo".to_string();
        project.startup_command = Some("touch startup-ran".to_string());
        project
            .env
            .insert("PROJECT_ONLY".to_string(), "from-the-project".to_string());
        engine.projects.push(project);
        Self {
            root,
            repo,
            origin,
            mine,
            engine,
            _scratch: scratch,
        }
    }

    /// The project's worktree listing offers the person's worktree as theirs.
    fn listing_offers_the_persons_worktree(&mut self) {
        let project = self.engine.projects[0].clone();
        self.engine.spawn_project_worktrees_worker(project, None);
        let mut listed = None;
        let _ = pump_until(&mut self.engine, |event| match event {
            WorkerEvent::ProjectWorktreesReady { result, .. } => {
                listed = Some(result.clone().expect("the listing"));
                true
            }
            _ => false,
        });
        let listed = listed.unwrap();
        let offered = listed
            .iter()
            .find(|entry| entry.path == self.mine)
            .expect("the person's worktree is listed");
        assert!(offered.is_external(), "{offered:?}");
        assert!(offered.is_selectable(), "{offered:?}");
        assert_eq!(offered.branch.as_deref(), Some("mine"));
    }

    /// An agent created in the worktree runs in it as it is: nothing made,
    /// copied or run, with the note, the project's environment and a new
    /// conversation. Its id.
    fn create_runs_in_place(&mut self) -> String {
        let before = repository_state(&self.repo, &self.mine);
        let (launch, said) = create_in(&mut self.engine, &self.mine, "otter");
        let created = final_of(&said);
        assert!(
            created
                .message
                .contains("are your own: dux did not create them"),
            "the note: {}",
            created.message
        );
        assert!(
            !launch.resume,
            "a new conversation, never one of the person's"
        );
        assert!(
            launch
                .env
                .iter()
                .any(|(name, value)| name == "PROJECT_ONLY" && value == "from-the-project"),
            "the project's environment: {:?}",
            launch.env
        );
        assert_eq!(repository_state(&self.repo, &self.mine), before);
        assert!(!self.mine.join("startup-ran").exists());
        let otter = agent_in(&self.engine, &self.mine);
        assert!(matches!(
            self.engine.session_by_id(&otter).unwrap().workspace,
            crate::model::AgentWorkspace::External(_)
        ));
        otter
    }

    /// The Changes pane of agent `id` lists a new file in the worktree.
    fn changes_are_seen(&mut self, id: &str) {
        assert_eq!(
            probe(&mut self.engine, id),
            crate::git::FolderRepoStatus::WorkingRepo
        );
        std::fs::write(self.mine.join("b.txt"), "b\n").unwrap();
        let watched = self
            .engine
            .set_watched_session(Some(id))
            .expect("the Changes pane watches the worktree");
        assert_eq!(watched, self.mine);
        self.engine.spawn_changed_files_refresh(watched);
        let _ = pump_until(&mut self.engine, |event| {
            matches!(event, WorkerEvent::ChangedFilesReady { .. })
        });
        let unstaged: Vec<&str> = self
            .engine
            .unstaged_files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert!(unstaged.contains(&"b.txt"), "{unstaged:?}");
    }

    /// Agent `id` stages and commits the new file.
    fn stage_and_commit(&mut self, id: &str) {
        self.engine
            .apply_wire(WireCommand::StageFile {
                session_id: id.to_string(),
                path: "b.txt".to_string(),
            })
            .unwrap();
        let mine = self.mine.clone();
        // Without the index lock git status takes to refresh the index, which
        // would make the stage it waits on fail.
        let _ = pump_until(&mut self.engine, |_| {
            git(&mine, &["--no-optional-locks", "status", "--porcelain=v1"]).contains("A  b.txt")
        });
        let before_commit = git(&mine, &["rev-parse", "HEAD"]);
        self.engine
            .apply_wire(WireCommand::CommitChanges {
                session_id: id.to_string(),
                message: "add b".to_string(),
            })
            .unwrap();
        let _ = pump_until(&mut self.engine, |_| {
            git(&mine, &["rev-parse", "HEAD"]) != before_commit
        });
        assert_eq!(git(&mine, &["log", "-1", "--format=%s"]), "add b");
        assert_eq!(git(&mine, &["show", "HEAD:b.txt"]), "b");
    }

    /// Agent `id` pushes its branch to origin under the same name and writes
    /// no upstream into the person's configuration.
    fn push_sets_no_upstream(&mut self, id: &str) {
        self.engine
            .apply_wire(WireCommand::Push {
                session_id: id.to_string(),
            })
            .unwrap();
        let pushed = pump_until(&mut self.engine, is_status_final);
        assert!(
            final_of(&pushed).message.contains("Pushed"),
            "{:?}",
            final_of(&pushed)
        );
        assert_eq!(
            git(&self.origin, &["rev-parse", "--verify", "refs/heads/mine"]),
            git(&self.mine, &["rev-parse", "HEAD"])
        );
        for key in ["branch.mine.remote", "branch.mine.merge"] {
            assert_eq!(
                git_or_empty(&self.mine, &["config", "--get", key]),
                "",
                "{key}"
            );
        }
    }

    /// A branch switched in the worktree outside dux becomes agent `id`'s.
    fn branch_switch_is_followed(&mut self, id: &str) {
        git(&self.mine, &["switch", "-q", "-c", "switched"]);
        self.engine.update_branch_sync_sessions();
        let entry = self
            .engine
            .branch_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.session_id == id)
            .cloned()
            .expect("branch sync follows the agent");
        let update = super::branch_sync_update(
            &entry,
            &crate::git::current_branch_opt(&self.mine).unwrap().unwrap(),
            &mut std::collections::HashMap::new(),
            &mut std::collections::HashSet::new(),
            &std::sync::Mutex::new(std::collections::HashSet::new()),
            &mut super::BranchSyncFailures::default(),
        )
        .expect("the pass saw the switch");
        self.engine
            .process_worker_event(WorkerEvent::BranchSyncReady(vec![update]));
        assert_eq!(
            self.engine.session_by_id(id).unwrap().branch_name(),
            Some("switched")
        );
    }

    /// Deleting agent `id` removes its record; the worktree, its files, its
    /// branches and its registration stay.
    fn delete_keeps_the_worktree(&mut self, id: &str) {
        let before = repository_state(&self.repo, &self.mine);
        let outcome = self
            .engine
            .apply_wire(WireCommand::DeleteSession {
                session_id: id.to_string(),
                delete_worktree: false,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .expect("the delete");
        let deleted = outcome.status.expect("the delete says so");
        assert!(
            deleted.message.contains("stay as they are"),
            "{}",
            deleted.message
        );
        assert!(self.engine.session_by_id(id).is_none());
        assert!(
            self.engine
                .session_store
                .load_sessions()
                .unwrap()
                .iter()
                .all(|session| session.id != id),
            "the record is gone from the store"
        );
        assert_eq!(repository_state(&self.repo, &self.mine), before);
        assert_intact(&self.repo, &self.mine, "mine", "notes.txt");
        assert_intact(&self.repo, &self.mine, "switched", "b.txt");
    }

    /// The project deleted with its worktrees while a second agent runs in
    /// another worktree of the person's: its program is asked to stop the
    /// orderly way and ends, its worktree stays, and the final says so.
    fn project_delete_keeps_a_running_agents_worktree(&mut self) {
        let theirs = add_persons_worktree(
            &self.repo,
            &self.root.path().join("elsewhere").join("theirs"),
            "theirs",
        );
        std::fs::write(theirs.join("draft.txt"), "draft\n").unwrap();
        let _ = create_in(&mut self.engine, &theirs, "heron");
        let heron = agent_in(&self.engine, &theirs);
        let tab = self
            .engine
            .session_by_id(&heron)
            .unwrap()
            .slot_tab_id()
            .to_owned();
        assert!(self.engine.providers.contains_key(&tab), "its program runs");
        let before = repository_state(&self.repo, &theirs);

        let reaction = self
            .engine
            .apply(Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "demo".into(),
            })
            .unwrap();
        // No worktree of dux's goes, so there is no mount to look for and the
        // deletion ends at once.
        let said = statuses(&reaction);
        assert!(
            self.engine.terminating_ptys.iter().any(|entry| entry
                .owner
                .as_ref()
                .is_some_and(|owner| owner.session_id == heron)),
            "its program was asked to stop, not dropped"
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.engine.terminating_ptys.is_empty() {
            assert!(Instant::now() < deadline, "its program never ended");
            let _ = self.engine.reap_terminating_ptys();
            std::thread::sleep(Duration::from_millis(50));
        }
        let project_final = final_of(&said);
        assert_eq!(
            project_final.tone,
            StatusTone::Info,
            "{}",
            project_final.message
        );
        assert!(
            project_final.message.contains(&format!(
                "The worktree you made at {} stays as it is.",
                crate::home_path::shorten_home(&theirs)
            )),
            "{}",
            project_final.message
        );
        assert!(self.engine.sessions.is_empty());
        assert_eq!(self.engine.projects, []);
        assert_eq!(repository_state(&self.repo, &theirs), before);
        assert_intact(&self.repo, &theirs, "theirs", "draft.txt");
        assert_intact(&self.repo, &self.mine, "switched", "notes.txt");
    }
}

/// One agent's whole life in the person's own worktree: listed and offered,
/// created in place, its changes seen, staged, committed and pushed, its
/// branch followed when switched outside dux, and deleted; then the project
/// deleted with its worktrees while a second such agent runs. At every step
/// the person's worktree, its files, its registration and its branch stay
/// theirs.
#[test]
fn an_agent_lives_and_goes_in_the_persons_own_worktree() {
    let mut life = Life::new();
    life.listing_offers_the_persons_worktree();
    let otter = life.create_runs_in_place();
    life.changes_are_seen(&otter);
    life.stage_and_commit(&otter);
    life.push_sets_no_upstream(&otter);
    life.branch_switch_is_followed(&otter);
    life.delete_keeps_the_worktree(&otter);
    life.project_delete_keeps_a_running_agents_worktree();
}
