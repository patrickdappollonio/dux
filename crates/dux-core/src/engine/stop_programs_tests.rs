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
    terminal_running_in(engine, dir, "exec sleep 60")
}

/// A project terminal whose shell `cd`s into `dir` and then runs `then`.
fn terminal_running_in(engine: &mut Engine, dir: &Path, then: &str) -> (String, u32) {
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        format!("cd '{}' && {then}", dir.display()),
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
    let name = engine.companion_terminals[&terminal_id].label.clone();
    assert_eq!(
        under,
        crate::prose::Prose::new()
            .quoted(&name)
            .text(" of project ")
            .quoted("p1-name"),
        "{}",
        under.plain()
    );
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
        crate::worktree_manager::RemovalAsked::Duxs(crate::worktree_manager::BranchRemoval::Delete),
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

/// A program the question named, as dux found it standing in the folder.
fn found(pid: u32, start_time: u64, command: &str) -> crate::folder_programs::FolderProgram {
    crate::folder_programs::FolderProgram {
        pid,
        start_time,
        command: command.to_string(),
        session: crate::process_sessions::ProcessSession::started_now(pid),
        under: None,
    }
}

fn target_naming(
    programs: &[&crate::folder_programs::FolderProgram],
) -> crate::folder_programs::StopProgramsTarget {
    crate::folder_programs::StopProgramsTarget {
        asked: crate::folder_programs::QuestionId::next(),
        project_id: "p1".to_string(),
        folder: "/w/agent".to_string(),
        delete_branch: false,
        maker_unknown: false,
        programs: programs.iter().map(|program| (*program).into()).collect(),
    }
}

/// A named program still running after SIGKILL (or one dux cannot signal)
/// keeps the worktree, and the final names it and says what to do.
#[test]
fn a_program_that_survives_the_forced_stop_keeps_the_worktree_and_is_named() {
    // No signal reaches pid 0 through the stop, so the row stays.
    let stuck = found(0, 7, "stuck-helper");
    let target = target_naming(&[&stuck]);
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
        &|| Ok(vec![stuck.clone()]),
        &|| Ok(vec![row.clone()]),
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

/// Only what dux itself finds standing in the folder at the moment of
/// stopping is signalled, and only when the request named it: a program the
/// request names that dux does not find there, or finds in another session
/// than the one named, keeps running.
#[test]
fn a_named_program_the_server_does_not_find_there_is_not_signalled() {
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn a program");
    let pid = child.id();
    let table = crate::process_sessions::read_process_table_strict().expect("the table");
    let row = table
        .iter()
        .find(|row| row.pid == pid)
        .expect("listed")
        .clone();
    let named = found(pid, row.start_time, "sleep");
    let target = target_naming(&[&named]);
    let in_another_session = crate::folder_programs::FolderProgram {
        session: crate::process_sessions::ProcessSession::started_now(1),
        ..named.clone()
    };
    for (what, there) in [
        ("not found in the folder", Vec::new()),
        ("found in another session", vec![in_another_session]),
    ] {
        crate::folder_programs::stop_named_with(
            &target,
            Duration::ZERO,
            &|| Ok(there.clone()),
            &crate::process_sessions::read_process_table_strict,
        )
        .expect("nothing named stands there");
        assert!(
            matches!(child.try_wait(), Ok(None)),
            "{what}: the program was signalled"
        );
    }
    crate::folder_programs::stop_named_with(
        &target,
        Duration::from_secs(5),
        &|| Ok(vec![named.clone()]),
        &crate::process_sessions::read_process_table_strict,
    )
    .expect("found and named, so stopped");
    let ended = child.wait().expect("reaped");
    assert!(!ended.success(), "it ended by a signal");
}

/// What dux finds standing in `folder` now, as a question would name it.
fn named_in(engine: &Engine, folder: &Path) -> Vec<crate::folder_programs::NamedProgram> {
    match engine.process_registry.cwd_occupancy(folder, &[]) {
        Some(crate::process_sessions::CwdOccupancy::Programs(programs)) => {
            programs.iter().map(Into::into).collect()
        }
        other => panic!("programs stand there, got {other:?}"),
    }
}

fn alive(pid: u32) -> bool {
    crate::process_sessions::read_process_table_strict()
        .expect("the table")
        .iter()
        .any(|row| row.pid == pid && !row.exited)
}

/// A worktree no agent holds any more, with a project terminal standing in it.
fn kept_worktree_with_a_terminal(
    then: &str,
) -> (
    Engine,
    crate::test_scratch::ScratchDir,
    PathBuf,
    String,
    u32,
) {
    let (mut engine, tmp) = test_engine();
    engine.config.stop_programs_wait_seconds = 1;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    engine.sessions.clear();
    let (terminal_id, pid) = terminal_running_in(&mut engine, &worktree, then);
    (engine, tmp, worktree, terminal_id, pid)
}

/// A shell `cd`'d into the worktree that runs a program there stands in it
/// twice: the question names both, and the one answer stops both and
/// finishes the delete.
#[test]
fn a_shell_and_its_child_in_the_worktree_are_both_named_and_both_stopped() {
    let (mut engine, _tmp, worktree, terminal_id, shell) =
        kept_worktree_with_a_terminal("sleep 60; exit 0");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let programs = loop {
        let programs = named_in(&engine, &worktree);
        if programs.len() == 2 {
            break programs;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the shell and its child: {programs:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    // `sh` is bash on macOS, so the shell is told apart by its pid, not its name.
    assert!(
        programs.iter().any(|program| program.pid == shell),
        "the shell {shell} is named: {programs:?}"
    );
    let child = programs
        .iter()
        .find(|program| program.command == "sleep")
        .expect("the child")
        .pid;
    assert_ne!(child, shell, "{programs:?}");
    let question = crate::folder_programs::question(crate::folder_programs::StopProgramsTarget {
        asked: crate::folder_programs::QuestionId::next(),
        project_id: "p1".to_string(),
        folder: worktree.to_string_lossy().into_owned(),
        delete_branch: false,
        maker_unknown: false,
        programs,
    });
    assert!(
        question
            .message()
            .contains("have it as their current folder"),
        "{question}"
    );
    let ask = crate::folder_programs::asked(&question)
        .expect("asks")
        .clone();

    let outcome = engine
        .apply_wire(crate::wire::WireCommand::StopProgramsAndDeleteWorktree { target: ask.target })
        .expect("admitted");
    let key = outcome
        .status
        .and_then(|status| status.key)
        .expect("a busy");
    let ended = final_text(final_of(&mut engine, &key));
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert!(ended.starts_with("Stopped "), "{ended}");
    assert!(!worktree.exists(), "the delete finished: {ended}");
    assert!(!alive(shell) && !alive(child), "both were stopped");
}

/// Stopping programs that run under a terminal another device drives is
/// refused, naming that device, and nothing is signalled; going ahead over
/// everybody stops them.
#[test]
fn stopping_a_program_in_a_row_another_device_drives_is_refused_unless_forced() {
    let (mut engine, _tmp, worktree, terminal_id, pid) =
        kept_worktree_with_a_terminal("exec sleep 60");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while named_in_or_none(&engine, &worktree).is_none() {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    let target = crate::folder_programs::StopProgramsTarget {
        asked: crate::folder_programs::QuestionId::next(),
        project_id: "p1".to_string(),
        folder: worktree.to_string_lossy().into_owned(),
        delete_branch: false,
        maker_unknown: false,
        programs: named_in(&engine, &worktree),
    };
    let owners = std::sync::Arc::new(crate::pty_owners::PtySizeOwners::default());
    engine
        .attachments
        .use_owners(std::sync::Arc::clone(&owners));
    owners.join_row(&terminal_id, engine.pty_row(&terminal_id));
    let driver = crate::pty_owners::PageId::parse(&"a".repeat(32)).expect("a page");
    let seat = owners.take_seat(Some(&driver), &terminal_id);
    owners.may_write(
        &terminal_id,
        seat.id(),
        Some("Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"),
        || {},
    );
    let other = crate::pty_owners::PageId::parse(&"b".repeat(32)).expect("a page");

    engine.dispatch_policy = Some(crate::attachments::Policy {
        asker: crate::attachments::Asker::Pages(vec![other.clone()]),
        ..crate::attachments::Policy::default()
    });
    let refused = engine
        .apply_wire(crate::wire::WireCommand::StopProgramsAndDeleteWorktree {
            target: target.clone(),
        })
        .expect_err("another device drives the terminal")
        .to_string();
    assert!(refused.contains("Firefox on Linux"), "{refused}");
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(pid), "nothing was signalled");
    assert!(worktree.exists());

    engine.dispatch_policy = Some(crate::attachments::Policy {
        asker: crate::attachments::Asker::Pages(vec![other]),
        force: true,
        ..crate::attachments::Policy::default()
    });
    let outcome = engine
        .apply_wire(crate::wire::WireCommand::StopProgramsAndDeleteWorktree { target })
        .expect("forced");
    engine.dispatch_policy = None;
    let key = outcome
        .status
        .and_then(|status| status.key)
        .expect("a busy");
    let ended = final_text(final_of(&mut engine, &key));
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert!(!alive(pid), "forced, the program was stopped: {ended}");
    assert!(!worktree.exists(), "{ended}");
}

fn named_in_or_none(engine: &Engine, folder: &Path) -> Option<()> {
    match engine.process_registry.cwd_occupancy(folder, &[]) {
        Some(crate::process_sessions::CwdOccupancy::Programs(_)) => Some(()),
        _ => None,
    }
}

/// A stop asked from one browser tells only that browser how it goes.
#[test]
fn a_stop_asked_from_a_browser_reports_to_that_browser() {
    let (mut engine, _tmp, worktree, terminal_id, _pid) =
        kept_worktree_with_a_terminal("exec sleep 60");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while named_in_or_none(&engine, &worktree).is_none() {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    let target = crate::folder_programs::StopProgramsTarget {
        asked: crate::folder_programs::QuestionId::next(),
        project_id: "p1".to_string(),
        folder: worktree.to_string_lossy().into_owned(),
        delete_branch: false,
        maker_unknown: false,
        programs: named_in(&engine, &worktree),
    };
    let browser = crate::statusline::StatusScope::Connection("c1".to_string());
    engine.current_origin = browser.clone();
    let outcome = engine
        .apply_wire(crate::wire::WireCommand::StopProgramsAndDeleteWorktree { target })
        .expect("admitted");
    engine.current_origin = crate::statusline::StatusScope::All;
    let busy = outcome.status.expect("a busy");
    assert_eq!(busy.scope, browser);
    let key = busy.key.expect("keyed");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let resolved = loop {
        assert!(std::time::Instant::now() < deadline, "the op never ended");
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let crate::worker::WorkerEvent::StatusOpCompleted { resolved } = &event
            && resolved.key == key
        {
            break resolved.clone();
        }
        engine.process_worker_event(event);
    };
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert_eq!(resolved.scope, browser);
}

/// Keeping a worktree settles its question on every surface, and when the
/// worktree has gone meanwhile the answer says so instead of claiming to
/// have kept it.
#[test]
fn keeping_settles_the_question_and_tells_the_truth_about_a_gone_worktree() {
    let (mut engine, tmp) = test_engine();
    let gone = tmp.path().join("gone-worktree");
    let folder = gone.to_string_lossy().into_owned();
    let busy = engine
        .keep_worktree_with_programs(&crate::folder_programs::QuestionId::next(), "p1", &folder)
        .expect("a question nothing settled can be kept");
    let key = busy.key.expect("keyed");
    let mut settled = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let ended = loop {
        assert!(std::time::Instant::now() < deadline, "the keep never ended");
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let crate::worker::WorkerEvent::StatusOpCompleted { resolved } = &event
            && resolved.key == key
        {
            break final_text(resolved.outcome.clone());
        }
        if let crate::engine::EventReaction::StopProgramsSettled(of) =
            engine.process_worker_event(event)
        {
            settled |= of.settled == crate::folder_programs::Settled::Worktree(folder.clone());
        }
    };
    assert!(settled, "every surface hears the question is settled");
    assert!(ended.contains("is already gone"), "{ended}");
    assert!(!ended.starts_with("Kept"), "{ended}");
}

/// A device that lost its connection while it drove the terminal a named
/// program runs under is in the way of stopping it, as it is of closing that
/// terminal; going ahead over everybody gets past it.
#[test]
fn a_device_that_dropped_while_driving_the_programs_terminal_is_in_the_way() {
    let (mut engine, _tmp, worktree, terminal_id, _pid) =
        kept_worktree_with_a_terminal("exec sleep 60");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while named_in_or_none(&engine, &worktree).is_none() {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    let command = crate::wire::WireCommand::StopProgramsAndDeleteWorktree {
        target: crate::folder_programs::StopProgramsTarget {
            asked: crate::folder_programs::QuestionId::next(),
            project_id: "p1".to_string(),
            folder: worktree.to_string_lossy().into_owned(),
            delete_branch: false,
            maker_unknown: false,
            programs: named_in(&engine, &worktree),
        },
    };
    engine.attachments.register(
        "e1",
        crate::attachments::ConnectionFacts {
            surface: crate::attachments::Surface::Browser,
            device: None,
            address: Some("192.168.1.5".parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        },
        None,
    );
    engine.attachments.lose_a_driver(
        "e1",
        crate::attachments::Target {
            kind: crate::attachments::TargetKind::Terminal,
            id: terminal_id.clone(),
            agent: None,
        },
        std::time::Instant::now(),
        Duration::from_secs(300),
    );

    let refused = engine.guard_wire(&command).expect_err("in the way");
    assert!(refused.to_string().contains("192.168.1.5"), "{refused}");
    engine.dispatch_policy = Some(crate::attachments::Policy {
        force: true,
        ..crate::attachments::Policy::default()
    });
    let held = engine.guard_wire(&command).expect("forced");
    engine.dispatch_policy = None;
    drop(held);
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
}

/// When dux cannot tell what stands in the worktree, the final is one
/// sentence that ends with the reason's own advice.
#[test]
fn a_stop_that_cannot_tell_what_stands_there_says_so_in_one_sentence() {
    let reason = crate::prose::Prose::new().text(
        "dux could not confirm what its processes left running there: a record of them was \
         still being written after 2 seconds; try again in a moment",
    );
    let sentence = crate::folder_programs::stop_failed(
        "/w/agent",
        &crate::folder_programs::StopFailure::Unsure(reason),
    );
    assert_eq!(
        sentence.message(),
        "Kept the worktree at /w/agent, and nothing was stopped or deleted, because dux \
         could not confirm what its processes left running there: a record of them was still being \
         written after 2 seconds; try again in a moment."
    );
}

/// Keeping a worktree that is still there says it was kept and stops
/// nothing: the program standing in it keeps running.
#[test]
fn keeping_a_worktree_that_is_still_there_says_so_and_stops_nothing() {
    let (mut engine, _tmp, worktree, terminal_id, pid) =
        kept_worktree_with_a_terminal("exec sleep 60");
    let busy = engine
        .keep_worktree_with_programs(
            &crate::folder_programs::QuestionId::next(),
            "p1",
            &worktree.to_string_lossy(),
        )
        .expect("a question nothing settled can be kept");
    let ended = final_text(final_of(&mut engine, &busy.key.expect("keyed")));
    let still_running = alive(pid);
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    assert!(ended.starts_with("Kept the worktree at "), "{ended}");
    assert!(still_running, "nothing was stopped");
    assert!(worktree.exists());
}

/// The person keeps a worktree whose drive has gone silent: the answer comes
/// at once and says it was kept, since nothing there was touched.
#[test]
fn keeping_a_worktree_on_a_silent_drive_says_it_was_kept() {
    let (mut engine, tmp) = test_engine();
    let worktree = tmp.path().join("far");
    std::fs::create_dir_all(&worktree).unwrap();
    let dead = crate::folder_wait::silence(&worktree);
    let _waiting = crate::folder_wait::look(&worktree);
    dead.pass_the_wait();
    let began = std::time::Instant::now();
    let busy = engine
        .keep_worktree_with_programs(
            &crate::folder_programs::QuestionId::next(),
            "p1",
            &worktree.to_string_lossy(),
        )
        .expect("a question nothing settled can be kept");
    let ended = final_text(final_of(&mut engine, &busy.key.expect("keyed")));
    drop(dead);
    assert!(began.elapsed() < Duration::from_secs(5));
    assert!(ended.starts_with("Kept the worktree at "), "{ended}");
}

/// A named program whose process id another process has taken since (same
/// id, later start time) is a different program, and is not signalled.
#[test]
fn a_named_program_whose_pid_was_reused_is_not_signalled() {
    let mut child = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn a program");
    let pid = child.id();
    let table = crate::process_sessions::read_process_table_strict().expect("the table");
    let start_time = table
        .iter()
        .find(|row| row.pid == pid)
        .expect("listed")
        .start_time;
    let now_there = found(pid, start_time, "sleep");
    let named_earlier = crate::folder_programs::FolderProgram {
        start_time: start_time - 1,
        ..now_there.clone()
    };
    let target = target_naming(&[&named_earlier]);
    crate::folder_programs::stop_named_with(
        &target,
        Duration::ZERO,
        &|| Ok(vec![now_there.clone()]),
        &crate::process_sessions::read_process_table_strict,
    )
    .expect("the named program is not there");
    std::thread::sleep(Duration::from_millis(200));
    let untouched = matches!(child.try_wait(), Ok(None));
    let _ = child.kill();
    let _ = child.wait();
    assert!(untouched, "the process that took the pid was signalled");
}

/// A project leaving dux settles every question about its worktrees, on
/// every surface.
#[test]
fn removing_a_project_settles_the_questions_about_its_worktrees() {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    engine
        .apply(crate::engine::Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1".to_string(),
        })
        .expect("removed");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        assert!(std::time::Instant::now() < deadline, "nothing settled");
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        if let crate::engine::EventReaction::StopProgramsSettled(settled) =
            engine.process_worker_event(event)
            && settled.settled == crate::folder_programs::Settled::Project("p1".to_string())
        {
            break;
        }
    }
}

/// A project that a configuration reload takes out of dux settles the
/// questions about its worktrees as removing it does.
#[test]
fn a_reload_that_drops_a_project_settles_the_questions_about_its_worktrees() {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let config = engine.config.clone();
    engine
        .apply_reloaded_config_for_drain(config)
        .expect("reloaded");
    let mut settled = Vec::new();
    while let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(200)) {
        if let crate::engine::EventReaction::StopProgramsSettled(of) =
            engine.process_worker_event(event)
        {
            settled.push(of.settled);
        }
    }
    assert_eq!(
        settled,
        vec![crate::folder_programs::Settled::Project("p1".to_string())]
    );
}

/// A settle closes the questions about its worktree or project asked before
/// it, and never one asked after it: the manager settles a worktree's
/// question when it admits the removal, and only then asks the new one.
#[test]
fn a_settle_closes_only_the_questions_asked_before_it() {
    use crate::folder_programs::{QuestionId, Settled, SettledLedger, Standing};
    let ledger = SettledLedger::default();
    let older = QuestionId::next();
    ledger.record(Settled::Worktree("/w/agent".to_string()));
    let newer = QuestionId::next();
    assert_eq!(ledger.standing(&older, "p1", "/w/agent"), Standing::Settled);
    assert_eq!(
        ledger.standing(&newer, "p1", "/w/agent"),
        Standing::Stands,
        "a settle from before the question was asked closed it"
    );
    assert_eq!(ledger.standing(&older, "p1", "/w/other"), Standing::Stands);

    ledger.record(Settled::Project("p1".to_string()));
    assert_eq!(ledger.standing(&newer, "p1", "/w/agent"), Standing::Settled);
    assert_eq!(ledger.standing(&newer, "p2", "/w/agent"), Standing::Stands);
}

/// When dux can no longer say whether a question stands, it says so instead
/// of claiming it does: settles after it were forgotten, or another run of
/// dux asked it.
#[test]
fn a_question_dux_cannot_answer_for_is_unknown() {
    use crate::folder_programs::{QuestionId, Settled, SettledLedger, Standing};
    let ledger = SettledLedger::default();
    let asked = QuestionId::next();
    let mut settles = 0;
    while ledger.standing(&asked, "p1", "/w/agent") == Standing::Stands {
        assert!(settles < 10_000, "the ledger never forgot a settle");
        ledger.record(Settled::Worktree(format!("/w/other-{settles}")));
        settles += 1;
    }
    assert_eq!(ledger.standing(&asked, "p1", "/w/agent"), Standing::Unknown);
    assert!(settles > 1, "forgot after {settles} settles");
    assert_eq!(
        ledger.standing(&QuestionId::next(), "p1", "/w/agent"),
        Standing::Stands,
        "a question asked after the forgotten settles still stands"
    );

    let elsewhere = QuestionId {
        run: "another-run".to_string(),
        ..QuestionId::next()
    };
    assert_eq!(
        SettledLedger::default().standing(&elsewhere, "p1", "/w/agent"),
        Standing::Unknown
    );
}

/// Stopping the programs from a dialog whose question was settled after it
/// was asked (here kept from another screen) is refused with a sentence, and
/// nothing is stopped or deleted.
#[test]
fn a_stop_answering_a_settled_question_is_refused_and_stops_nothing() {
    let (mut engine, _tmp, worktree, terminal_id, pid) =
        kept_worktree_with_a_terminal("exec sleep 60");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while named_in_or_none(&engine, &worktree).is_none() {
        assert!(std::time::Instant::now() < deadline, "the shell never cd'd");
        std::thread::sleep(Duration::from_millis(20));
    }
    let folder = worktree.to_string_lossy().into_owned();
    let target = crate::folder_programs::StopProgramsTarget {
        asked: crate::folder_programs::QuestionId::next(),
        project_id: "p1".to_string(),
        folder: folder.clone(),
        delete_branch: false,
        maker_unknown: false,
        programs: named_in(&engine, &worktree),
    };
    engine
        .keep_worktree_with_programs(&target.asked, "p1", &folder)
        .expect("the question stands, so it can be kept");

    let refused = engine.stop_programs_and_delete_worktree(target);
    std::thread::sleep(Duration::from_millis(200));
    let still_running = alive(pid);
    if let Some(terminal) = engine.companion_terminals.remove(&terminal_id) {
        terminal.client.force_terminate();
    }
    let refused = refused.expect_err("refused");
    assert!(
        refused
            .to_string()
            .starts_with("Nothing was stopped or deleted: the question about the worktree at "),
        "{refused}"
    );
    assert!(still_running, "the refused stop signalled the program");
    assert!(worktree.exists(), "the refused stop deleted the worktree");
}

/// A Keep pressed on a dialog whose question was settled since is refused and
/// settles nothing: a question asked after that settle, about the same
/// worktree, stays open.
#[test]
fn a_keep_answering_a_settled_question_leaves_a_newer_question_open() {
    use crate::folder_programs::{QuestionId, Settled, Standing};
    let (mut engine, _tmp) = test_engine();
    let folder = "/w/agent";
    let old = QuestionId::next();
    engine.settle_stop_programs(Settled::Worktree(folder.to_string()));
    let newer = QuestionId::next();

    let refused = engine
        .keep_worktree_with_programs(&old, "p1", folder)
        .expect_err("the old question was settled");
    assert!(
        refused
            .to_string()
            .starts_with("Nothing was changed: the question about the worktree at /w/agent"),
        "{refused}"
    );
    let reasoned = crate::answer::reason_of(&refused);
    assert_eq!(reasoned.reason, crate::answer::Reason::Changed);
    assert_eq!(reasoned.subject, Some(crate::answer::Subject::Worktree));
    assert_eq!(
        engine
            .removal_coordination
            .settled_programs
            .standing(&newer, "p1", folder),
        Standing::Stands,
        "the refused keep settled the newer question"
    );
}
