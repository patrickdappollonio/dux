//! A worktree kept for the programs standing in it asks whether to stop them
//! and delete it, and stopping them finishes the delete.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::engine::test_support::{agent_worktree, repo, sample_project, test_engine};
use crate::engine::{Engine, Final};
use crate::status_text::StatusText;

fn cwd_of(pid: u32) -> Option<PathBuf> {
    crate::file_drop::process_cwds(&[pid]).found.remove(&pid)
}

/// A project terminal whose shell `cd`s into `dir` and stays: a program dux
/// started under something other than the agent being deleted.
fn terminal_standing_in(engine: &mut Engine, dir: &Path) -> (String, u32) {
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        format!("cd '{}' && exec sleep 60", dir.display()),
    ];
    let (terminal_id, _) = engine
        .create_project_terminal("p1", 24, 80)
        .expect("project terminal");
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
    (terminal_id, pid)
}

/// Delete `s-agent` with its worktree and answer the sentence its removal kept
/// the worktree with.
fn kept_by_delete(engine: &mut Engine) -> StatusText {
    let begun =
        engine.begin_delete_session("s-agent", crate::engine::WorktreeOnDelete::Remove, None);
    assert!(
        matches!(
            begun,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "the delete defers its worktree removal"
    );
    engine.finish_delete_session("s-agent").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let ended = match &event {
            crate::worker::WorkerEvent::WorktreeRemoveCompleted { result, .. } => {
                Some(result.clone())
            }
            _ => None,
        };
        engine.process_worker_event(event);
        match ended {
            Some(Err(kept)) => return kept,
            Some(Ok(_)) => panic!("the worktree was removed with a program working in it"),
            None => {}
        }
    }
    panic!("the removal never reported");
}

/// The final of the status op keyed `key`, processing every event before it.
fn final_of(engine: &mut Engine, key: &str) -> Final {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let crate::worker::WorkerEvent::StatusOpCompleted { resolved } = &event
            && resolved.key == key
        {
            return resolved.outcome.clone();
        }
        engine.process_worker_event(event);
    }
    panic!("the op never ended");
}

fn final_text(outcome: Final) -> String {
    match outcome {
        Final::Message { text, .. } => text,
        Final::Clear => panic!("expected a sentence"),
    }
}

/// The real case: a program dux started under something else (here a project
/// terminal; in the field a helper of another agent's shared CLI service) has the
/// deleted agent's worktree as its current folder. The delete keeps the
/// worktree and asks, naming the program and what it runs under; answering
/// "stop them and delete" stops exactly that program and removes the worktree.
#[test]
fn a_program_in_the_worktree_is_asked_about_and_stopping_it_finishes_the_delete() {
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 1;
    engine.config.stop_programs_wait_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    let (terminal_id, pid) = terminal_standing_in(&mut engine, &worktree);

    let kept = kept_by_delete(&mut engine);
    let ask = crate::folder_programs::asked(&kept)
        .unwrap_or_else(|| panic!("the kept worktree is a question: {kept}"))
        .clone();
    assert!(worktree.exists(), "nothing deleted before the answer");
    assert!(cwd_of(pid).is_some(), "nothing stopped before the answer");
    assert_eq!(ask.target.project_id, "p1");
    assert_eq!(Path::new(&ask.target.folder), worktree.as_path());
    let [program] = ask.target.programs.as_slice() else {
        panic!("one program named: {:?}", ask.target.programs);
    };
    assert_eq!(program.pid, pid);
    assert_eq!(program.command, "sleep");
    let under = crate::prose::Prose::from_segments(program.under.clone().expect("dux knows"));
    assert!(under.plain().contains("terminal"), "{}", under.plain());
    assert!(
        kept.message()
            .contains(&format!("sleep (pid {pid}, under ")),
        "{kept}"
    );

    let busy = engine
        .stop_programs_and_delete_worktree(ask.target)
        .expect("admitted");
    assert_eq!(busy.tone, crate::statusline::StatusTone::Busy);
    let ended = final_text(final_of(&mut engine, busy.key.as_deref().expect("keyed")));
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert!(
        ended.starts_with("Stopped sleep. Removed the worktree at "),
        "{ended}"
    );
    assert!(!worktree.exists(), "the delete finished");
    assert!(cwd_of(pid).is_none(), "the named program was stopped");
}

/// The worktree manager asks the same question for a worktree a delete kept,
/// with the branch answer the manager was given.
#[test]
fn the_worktree_manager_asks_about_programs_in_a_kept_worktree() {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    // Kept by an earlier delete: no agent holds it any more.
    engine.sessions.clear();
    let (terminal_id, pid) = terminal_standing_in(&mut engine, &worktree);

    let admitted = match engine.admit_manager_removal(
        "p1",
        &worktree,
        crate::worktree_manager::BranchRemoval::Delete,
    ) {
        Some(crate::worktree_manager::RemovalAdmission::Admitted(ticket)) => ticket,
        other => panic!("admitted, got {other:?}"),
    };
    let outcome = admitted.run();
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    let Err(crate::worktree_manager::RemovalError::Programs(question)) = outcome else {
        panic!("a question, got {outcome:?}");
    };
    let ask = crate::folder_programs::asked(&question).expect("asks");
    assert!(ask.target.delete_branch);
    assert_eq!(ask.target.programs.len(), 1);
    assert_eq!(ask.target.programs[0].pid, pid);
    assert!(worktree.exists());
}

/// A named program still running after SIGKILL (or one dux cannot signal)
/// keeps the worktree, and the final names it and says what to do.
#[test]
fn a_program_that_survives_the_forced_stop_keeps_the_worktree_and_is_named() {
    let target = crate::folder_programs::StopProgramsTarget {
        project_id: "p1".to_string(),
        folder: "/w/agent".to_string(),
        delete_branch: false,
        programs: vec![crate::folder_programs::NamedProgram {
            // No signal reaches pid 0 through the stop, so the row stays.
            pid: 0,
            start_time: 7,
            command: "stuck-helper".to_string(),
            under: None,
        }],
    };
    let row = crate::process_sessions::ProcRow {
        pid: 0,
        ppid: None,
        sid: Some(0),
        start_time: 7,
        name: "stuck-helper".to_string(),
        exited: false,
    };
    let failure = crate::folder_programs::stop_named_with(
        &target,
        Duration::ZERO,
        &|| Ok(vec![row.clone()]),
        &|_| crate::file_drop::CwdReport::default(),
    )
    .expect_err("it never stops");
    let crate::folder_programs::StopFailure::Survived(left) = &failure else {
        panic!("survived, got {failure:?}");
    };
    assert_eq!(left, &target.programs);
    let sentence = crate::folder_programs::stop_failed(&target.folder, &failure);
    assert_eq!(
        sentence.message(),
        "Kept the worktree at /w/agent: stuck-helper (pid 0) was still running after dux \
         asked it to stop and then force-stopped it, or could not be signalled, so nothing \
         was deleted. Stop it yourself (it may belong to another user), then remove the \
         worktree from the worktree manager."
    );
}

/// Only the programs the question named are stopped: a process with the same
/// name, or the same pid and another start time, is left alone.
#[test]
fn only_the_named_process_is_signalled() {
    let target = crate::folder_programs::StopProgramsTarget {
        project_id: "p1".to_string(),
        folder: "/w/agent".to_string(),
        delete_branch: false,
        programs: vec![crate::folder_programs::NamedProgram {
            pid: 0,
            start_time: 7,
            command: "helper".to_string(),
            under: None,
        }],
    };
    // pid 0 again, but a later process reusing it: not the one named.
    let reused = crate::process_sessions::ProcRow {
        pid: 0,
        ppid: None,
        sid: Some(0),
        start_time: 8,
        name: "helper".to_string(),
        exited: false,
    };
    crate::folder_programs::stop_named_with(
        &target,
        Duration::ZERO,
        &|| Ok(vec![reused.clone()]),
        &|_| crate::file_drop::CwdReport::default(),
    )
    .expect("nothing named is running, so nothing is in the way");
}
