//! A project terminal standing in a worktree keeps it, and the messages that
//! name what stands there.

use std::path::PathBuf;
use std::time::Duration;

use crate::engine::test_support::{agent_worktree, repo, sample_project, test_engine};

fn cwd_of(pid: u32) -> Option<PathBuf> {
    crate::file_drop::process_cwds(&[pid]).found.remove(&pid)
}

/// dux never removes a folder that something it started is still using,
/// whether in that folder or anywhere inside it. A project terminal is a PTY
/// dux started; its shell stands in an agent's worktree (the user `cd`'d there
/// to run the tests). Deleting the agent with its worktree keeps the folder,
/// because the occupancy question asks where a PTY's processes are, not only
/// where it was SPAWNED (the project root).
#[test]
fn a_project_terminal_standing_in_a_worktree_keeps_it() {
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        format!("cd '{}' && exec sleep 60", worktree.display()),
    ];
    let (terminal_id, _) = engine
        .create_project_terminal("p1", 24, 80)
        .expect("project terminal");
    let pid = engine.companion_terminals[&terminal_id]
        .client
        .process_session()
        .expect("a session")
        .sid;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while cwd_of(pid).as_deref() != Some(worktree.canonicalize().unwrap().as_path()) {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }

    let outcome = crate::engine::test_support::delete_through_pipeline(
        &mut engine,
        "s-agent",
        crate::engine::WorktreeOnDelete::Remove,
        None,
    );

    let removed = !worktree.exists();
    let still_there = cwd_of(pid);
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert!(
        !(removed && still_there.is_some()),
        "the worktree at {} was removed while the project terminal dux started (pid {pid}) \
         was still working in it (cwd now {:?}; delete outcome ok: {})",
        worktree.display(),
        still_there,
        outcome.is_ok()
    );
}

/// Running and not a zombie, on any platform.
fn alive(pid: i32) -> bool {
    u32::try_from(pid).is_ok_and(crate::file_drop::process_can_answer)
}

/// The registry keeps at most `SESSIONS_PER_AGENT` (256) sessions per agent,
/// but never forgets an old one something still runs in. An agent whose first
/// terminal left a server running, and which has since started 256 more
/// sessions (relaunches, terminals) in the same run, is deleted with its
/// worktree: the server is ended first, or the folder is kept.
#[test]
fn an_old_session_with_a_live_job_is_not_forgotten_by_the_per_agent_cap() {
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    let pidfile = tmp.path().join("job.pid");
    // The agent's first terminal: starts a server and is closed.
    let client = crate::pty::PtyClient::spawn_with_env(
        "sh",
        &[
            "-c".to_string(),
            format!(
                "set -m; nohup sleep 300 >/dev/null 2>&1 & echo $! > '{}'",
                pidfile.display()
            ),
        ],
        &worktree,
        24,
        80,
        100,
        &[],
    )
    .expect("spawn sh");
    let process = client.process_session().expect("a session");
    engine
        .process_registry
        .register("s-agent", process, client.spawn_dir());
    client.set_leader_exit_hook(engine.process_registry.leader_exit_hook(process));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let job: i32 = loop {
        if let Ok(text) = std::fs::read_to_string(&pidfile)
            && let Ok(pid) = text.trim().parse()
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the job never started"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut client = client;
    while client.try_wait().is_none() {
        assert!(std::time::Instant::now() < deadline, "sh never exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(client);
    engine
        .process_registry
        .wait_for_all_recordings(Duration::from_secs(5));
    // 256 later sessions of the same agent (tab relaunches, terminals), all
    // since ended.
    for n in 0..256u32 {
        engine.process_registry.register(
            "s-agent",
            crate::process_sessions::ProcessSession {
                sid: 3_000_000 + n,
                started_at: process.started_at,
                boot: process.boot,
            },
            &worktree,
        );
    }

    let outcome = crate::engine::test_support::delete_through_pipeline(
        &mut engine,
        "s-agent",
        crate::engine::WorktreeOnDelete::Remove,
        None,
    );
    let running = alive(job);
    let removed = !worktree.exists();
    if let Some(pid) = rustix::process::Pid::from_raw(job) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    assert!(
        !(running && removed),
        "the worktree at {} was removed while pid {job}, a server the agent's first terminal \
         left running there, was still running in it (delete outcome ok: {})",
        worktree.display(),
        outcome.is_ok()
    );
}

/// The question names the terminal standing in the worktree and offers to stop
/// it; nothing is ended to make way for the removal before it is answered.
#[test]
fn the_kept_message_names_the_terminal_standing_in_the_worktree() {
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        format!("cd '{}' && exec sleep 60", worktree.display()),
    ];
    let (terminal_id, _) = engine
        .create_project_terminal("p1", 24, 80)
        .expect("project terminal");
    let pid = engine.companion_terminals[&terminal_id]
        .client
        .process_session()
        .expect("a session")
        .sid;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while cwd_of(pid).as_deref() != Some(worktree.canonicalize().unwrap().as_path()) {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    let outcome = crate::engine::test_support::delete_through_pipeline(
        &mut engine,
        "s-agent",
        crate::engine::WorktreeOnDelete::Remove,
        None,
    );
    let alive = cwd_of(pid).is_some();
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    let message = match &outcome {
        Err(message) => message.to_string(),
        Ok(_) => "the delete reported success".to_string(),
    };
    assert!(worktree.exists(), "kept");
    assert!(alive, "the terminal was not ended to make way");
    assert!(message.contains("project terminal"), "{message}");
    assert!(
        message.contains("Stop it and delete the worktree, or keep the worktree."),
        "{message}"
    );
}

/// A folder that is, or holds, a dux project's repository is never deleted
/// or moved by a destructive file operation, and the refusal names the
/// project.
#[test]
fn a_folder_holding_a_projects_repository_is_refused_naming_the_project() {
    let (mut engine, tmp) = test_engine();
    let outer = tmp.path().join("code");
    let repo = outer.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut project = sample_project("p1", repo.to_str().unwrap());
    project.name = "Shop".to_string();
    engine.projects.push(project);
    for target in [&outer, &repo] {
        let claim = engine.worktree_ops().claim_for_destructive(target).unwrap();
        let refused = engine
            .destructive_check(target)
            .clear(&[&claim], "delete")
            .expect_err("a project's repository lives there");
        assert!(refused.0.contains("project \"Shop\""), "{refused}");
    }
    let elsewhere = tmp.path().join("elsewhere");
    let claim = engine
        .worktree_ops()
        .claim_for_destructive(&elsewhere)
        .unwrap();
    assert!(
        engine
            .destructive_check(&elsewhere)
            .clear(&[&claim], "delete")
            .is_ok()
    );
}

fn spawn_agent_terminal_in(
    engine: &mut crate::engine::Engine,
    session_id: &str,
    dir: &std::path::Path,
) -> (String, String) {
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        format!("cd '{}' && exec sleep 60", dir.display()),
    ];
    let (terminal_id, label) = engine
        .create_companion_terminal(session_id, 24, 80)
        .expect("companion terminal");
    let pid = engine.companion_terminals[&terminal_id]
        .client
        .process_session()
        .expect("a session")
        .sid;
    let want = dir.canonicalize().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while cwd_of(pid).as_deref() != Some(want.as_path()) {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    (terminal_id, label)
}

fn assert_terminal_occupant_chips(
    segments: &[crate::prose::ProseSegment],
    term_label: &str,
    agent_label: &str,
    folder: &std::path::Path,
) {
    use crate::prose::ProseSegment;
    assert!(
        segments.contains(&ProseSegment::Name {
            name: term_label.to_string(),
            quoted: true,
        }),
        "terminal name must be a chip segment: {segments:?}"
    );
    assert!(
        segments.contains(&ProseSegment::Name {
            name: agent_label.to_string(),
            quoted: true,
        }),
        "terminal's agent name must be a chip segment: {segments:?}"
    );
    assert!(
        segments.contains(&ProseSegment::Name {
            name: crate::home_path::shorten_home(folder),
            quoted: false,
        }),
        "folder must be a chip segment: {segments:?}"
    );
}

#[test]
fn agent_delete_refusal_chips_terminal_agent_and_folder_when_terminal_occupies_worktree() {
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let wt_delete = agent_worktree(&mut engine, tmp.path(), &repo, "victim");
    let _wt_other = agent_worktree(&mut engine, tmp.path(), &repo, "helper");
    let helper_label = engine.session_by_id("s-helper").unwrap().display_label();

    let (term_id, term_label) = spawn_agent_terminal_in(&mut engine, "s-helper", &wt_delete);
    assert!(matches!(
        engine.begin_delete_session("s-victim", crate::engine::WorktreeOnDelete::Remove, None),
        crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
    ));
    let _ = engine.finish_delete_session("s-victim").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let delete_err = loop {
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        match engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                session_id,
                result,
                kept_reason,
            }) if session_id == "s-victim" => {
                let reaction = engine.process_worker_event(
                    crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                        session_id,
                        result,
                        kept_reason,
                    },
                );
                let crate::engine::EventReaction::WorktreeRemoveFailed { message, .. } = reaction
                else {
                    panic!("expected WorktreeRemoveFailed, got {reaction:?}");
                };
                break message;
            }
            Ok(other) => {
                let _ = engine.process_worker_event(other);
            }
            Err(_) => assert!(
                std::time::Instant::now() < deadline,
                "the removal never reported"
            ),
        }
    };
    if let Some(t) = engine.companion_terminals.remove(&term_id) {
        t.client.force_terminate();
    }
    let segments = delete_err
        .segments()
        .expect("agent delete refusal must carry prose segments");
    assert_terminal_occupant_chips(segments, &term_label, &helper_label, &wt_delete);
}

#[test]
fn worktree_manager_refusal_chips_terminal_agent_and_folder_when_terminal_occupies_worktree() {
    use crate::worktree_manager::{BranchRemoval, RemovalAdmission, RemovalError};

    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    let project = sample_project("p1", repo.to_str().unwrap());
    let project_name = project.name.clone();
    engine.projects.push(project);
    let _wt_other = agent_worktree(&mut engine, tmp.path(), &repo, "helper");
    let helper_label = engine.session_by_id("s-helper").unwrap().display_label();
    let wt_free = engine
        .paths
        .worktrees_root
        .join(&project_name)
        .join("free-wt");
    std::fs::create_dir_all(wt_free.parent().unwrap()).unwrap();
    crate::engine::test_support::git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "free-branch",
            wt_free.to_str().unwrap(),
        ],
    );
    let wt_free = wt_free.canonicalize().unwrap();

    let (term_id, term_label) = spawn_agent_terminal_in(&mut engine, "s-helper", &wt_free);
    let Some(RemovalAdmission::Admitted(ticket)) = engine.admit_manager_removal(
        "p1",
        &wt_free,
        crate::worktree_manager::RemovalAsked::Duxs(BranchRemoval::Keep),
    ) else {
        panic!("expected manager removal to be admitted and fail in worker");
    };
    let manager_err = ticket
        .run()
        .expect_err("terminal standing in free worktree must keep it");
    if let Some(t) = engine.companion_terminals.remove(&term_id) {
        t.client.force_terminate();
    }
    let RemovalError::Programs(question) = manager_err else {
        panic!("expected RemovalError::Programs, got {manager_err:?}");
    };
    let segments = question
        .segments()
        .expect("the question must carry prose segments");
    assert_terminal_occupant_chips(segments, &term_label, &helper_label, &wt_free);
}

#[test]
fn leftover_folder_refusal_chips_terminal_agent_and_folder_when_terminal_occupies_folder() {
    use crate::leftover_folders::{
        LeftoverAdmission, LeftoverRemovalOutcome, leftover_removal_report,
    };

    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    let repo = repo(tmp.path());
    let project = sample_project("p1", repo.to_str().unwrap());
    let project_name = project.name.clone();
    engine.projects.push(project);
    let _wt_other = agent_worktree(&mut engine, tmp.path(), &repo, "helper");
    let helper_label = engine.session_by_id("s-helper").unwrap().display_label();
    let leftover = engine
        .paths
        .worktrees_root
        .join(&project_name)
        .join("leftover-wt");
    std::fs::create_dir_all(&leftover).unwrap();
    let leftover = leftover.canonicalize().unwrap();
    engine
        .session_store
        .upsert_project(&crate::config::ProjectConfig {
            id: "p1".to_string(),
            path: repo.to_string_lossy().into_owned(),
            name: Some(project_name),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .unwrap();
    let err = crate::git::remove_worktree(&repo, &leftover, "missing-branch", None)
        .expect_err("not a registered worktree");
    let _ = crate::leftover_folders::record_if_leftover(
        &engine.paths.sessions_db_path,
        &repo,
        "p1",
        Some(crate::model::BranchProvenance::CreatedByDux),
        err,
    );

    let (term_id, term_label) = spawn_agent_terminal_in(&mut engine, "s-helper", &leftover);
    let Some(LeftoverAdmission::Admitted(ticket)) =
        engine.admit_leftover_removal("p1", &leftover, Vec::new())
    else {
        panic!("expected leftover removal to be admitted and find terminal occupant");
    };
    let outcome = ticket
        .run()
        .expect("leftover removal run must return Busy outcome");
    if let Some(t) = engine.companion_terminals.remove(&term_id) {
        t.client.force_terminate();
    }
    assert!(
        matches!(outcome, LeftoverRemovalOutcome::Busy { .. }),
        "expected Busy outcome, got {outcome:?}"
    );
    let report = leftover_removal_report(leftover.to_str().unwrap(), &outcome);
    let segments = report
        .message
        .segments()
        .expect("leftover refusal must carry prose segments");
    assert_terminal_occupant_chips(segments, &term_label, &helper_label, &leftover);
}

#[cfg(target_os = "linux")]
#[test]
fn standalone_processes_keep_in_worktree_and_subfolder_names_both_places() {
    use std::os::unix::process::CommandExt;

    let tmp = tempfile::tempdir().unwrap();
    // The kernel reports a process's folder resolved, so the worktree is
    // spelled resolved when the temporary folder sits behind a symbolic link.
    let wt = tmp.path().canonicalize().unwrap().join("wt");
    let sub = wt.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let spawn_sleep = |dir: &std::path::Path| {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30").current_dir(dir);
        // SAFETY: setsid is async-signal-safe and allocates nothing.
        unsafe {
            cmd.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        cmd.spawn().unwrap()
    };
    let mut child_root = spawn_sleep(&wt);
    let mut child_sub = spawn_sleep(&sub);
    let registry = crate::process_sessions::AgentProcessRegistry::default();
    registry.register_standalone(
        "sa-root",
        crate::process_sessions::ProcessSession::started_now(child_root.id()),
        &wt,
    );
    registry.register_standalone(
        "sa-sub",
        crate::process_sessions::ProcessSession::started_now(child_sub.id()),
        &sub,
    );

    let prose = super::events::standalone_processes_keep_in(
        &registry,
        wt.to_str().unwrap(),
        super::events::RemovalPlace::Worktree,
    )
    .expect("standalone processes must keep worktree");
    let _ = child_root.kill();
    let _ = child_root.wait();
    let _ = child_sub.kill();
    let _ = child_sub.wait();

    let short_sub = crate::home_path::shorten_home(&sub);
    let plain = prose.plain();
    assert!(
        plain.contains(&format!("started in it and {short_sub}")),
        "must keep 'it' alongside the subfolder when processes started in both: {plain}"
    );
    assert!(
        prose
            .segments()
            .contains(&crate::prose::ProseSegment::Name {
                name: short_sub,
                quoted: false,
            }),
        "subfolder must be a chip: {:?}",
        prose.segments()
    );
}
