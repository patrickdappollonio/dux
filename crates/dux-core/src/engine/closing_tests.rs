//! A terminal or an agent's tab a person closed stays known to the engine as
//! closing until its program has really exited, and leaves in the reaper.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::engine::test_support::{sample_project, sample_session, sample_tab, test_engine};
use crate::engine::{
    ClosingShell, ClosingTab, ClosingTerminal, Command, Engine, EventReaction, ResolvedFinal,
    StatusUpdate,
};
use crate::ids::TabId;
use crate::model::{ProviderKind, SessionStatus, TerminalOwner};
use crate::operations::OperationKind;
use crate::pty::PtyClient;
use crate::pty_owners::RowKey;
use crate::statusline::StatusTone;
use crate::wire::WireCommand;

/// What a tab's close says last when the tab was its agent's last live one.
const DETACHED: &str = " That was the agent's last live tab, so the agent detached. It stays in \
                        Projects and can be reopened at any time.";

/// A shell that ignores the signals a close sends, so its close waits out the
/// grace; it prints once it ignores them.
const STUBBORN: &str = "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done";

struct Fixture {
    engine: Engine,
    _tmp: crate::test_scratch::ScratchDir,
    dir: tempfile::TempDir,
}

/// Project `p1` and agent `s1` on a real folder; terminals run `shell`.
fn fixture(shell: &str) -> Fixture {
    let (mut engine, tmp) = test_engine();
    let dir = tempfile::tempdir().expect("folder");
    let path = dir.path().to_string_lossy().to_string();
    engine.projects.push(sample_project("p1", &path));
    let mut session = sample_session("s1", "p1", "feat");
    session
        .workspace
        .as_managed_mut()
        .expect("managed test session")
        .worktree_path = path;
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec!["-c".to_string(), shell.to_string()];
    Fixture {
        engine,
        _tmp: tmp,
        dir,
    }
}

/// A program that exits on the first signal a close sends.
fn quick_provider(cwd: &Path) -> PtyClient {
    let args = ["-c".to_string(), "echo ready; exec cat".to_string()];
    let client = PtyClient::spawn_with_env("sh", &args, cwd, 24, 80, 1000, &[]).expect("spawn");
    wait_for_output(&client);
    client
}

/// Wait until terminating program `id` has exited, without reaping it.
fn wait_until_exited(engine: &mut Engine, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let entry = engine
            .terminating_ptys
            .iter_mut()
            .find(|entry| entry.id == id)
            .expect("still terminating");
        if crate::engine::lifecycle::pty_has_exited(&mut entry.client) {
            return;
        }
        assert!(Instant::now() < deadline, "{id} never exited");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stubborn_provider(cwd: &Path) -> PtyClient {
    let args = ["-c".to_string(), STUBBORN.to_string()];
    let client = PtyClient::spawn_with_env("sh", &args, cwd, 24, 80, 1000, &[]).expect("spawn");
    wait_for_output(&client);
    client
}

/// Wait for a program to print, which a stubborn one does once its signals
/// are ignored, so a close cannot overtake the trap.
fn wait_for_output(client: &PtyClient) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.has_output() {
        assert!(Instant::now() < deadline, "the program never printed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// [`wait_for_output`] for terminal `id`, handing it back.
fn ready(opened: anyhow::Result<(String, String)>, engine: &Engine) -> (String, String) {
    let (id, label) = opened.expect("terminal opens");
    wait_for_output(&engine.companion_terminals[&id].client);
    (id, label)
}

/// Every status a reaction carries, in order.
fn statuses(reaction: EventReaction) -> Vec<StatusUpdate> {
    match reaction {
        EventReaction::Status(status) => vec![status],
        EventReaction::Multi(items) => items.into_iter().flat_map(statuses).collect(),
        _ => Vec::new(),
    }
}

fn status_of(item: ResolvedFinal) -> StatusUpdate {
    match item.into_reaction() {
        EventReaction::Status(status) => status,
        other => panic!("a final with a sentence, got {other:?}"),
    }
}

/// Every closing program's wait ends now, as at the end of the shutdown wait.
fn end_the_wait(engine: &mut Engine) {
    let now = Instant::now();
    for entry in &mut engine.terminating_ptys {
        entry.deadline = now;
    }
}

/// Reap until nothing is terminating, collecting the finals.
fn reap_all(engine: &mut Engine) -> Vec<StatusUpdate> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut finals = Vec::new();
    while !engine.terminating_ptys.is_empty() {
        assert!(Instant::now() < deadline, "never reaped");
        finals.extend(
            engine
                .reap_terminating_ptys()
                .finals
                .into_iter()
                .map(status_of),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    finals
}

fn close_terminal(engine: &mut Engine, id: &str) -> Vec<StatusUpdate> {
    statuses(
        engine
            .apply(Command::DeleteTerminal {
                terminal_id: id.to_string(),
                force: false,
            })
            .expect("close"),
    )
}

#[test]
fn a_closed_terminal_stays_closing_in_its_row_until_the_wait_ends() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (first, label) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&first).unwrap().to_string();
    let (second, second_label) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    let (sort_order, created_at) = {
        let terminal = &engine.companion_terminals[&first];
        (terminal.sort_order, terminal.created_at)
    };

    let said = close_terminal(engine, &first);

    let key = format!("close-pty:{first}");
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].tone, StatusTone::Busy);
    assert_eq!(said[0].key.as_deref(), Some(key.as_str()));
    assert!(engine.status_op_is_live(&key));
    assert_eq!(said[0].message, format!("Closing {label}…"));
    assert!(!engine.companion_terminals.contains_key(&first));
    assert_eq!(
        engine.closing_terminals(),
        vec![(
            first.as_str(),
            &ClosingTerminal {
                owner: TerminalOwner::Project("p1".to_string()),
                label: label.clone(),
                sort_order,
                created_at,
                updated_at: created_at,
                foreground_cmd: None,
                close_seq: 1,
            }
        )]
    );
    assert_eq!(engine.terminal_row_id(&first), Some(row.as_str()));
    assert_eq!(engine.pty_row(&first), RowKey::Terminal(row.clone()));
    assert_eq!(engine.terminal_row_name(&row), second_label);
    assert!(!engine.terminal_row_is_closing(&row));
    let place = engine
        .spine()
        .terminals
        .into_iter()
        .find(|terminal| terminal.id == second)
        .and_then(|terminal| terminal.row)
        .expect("the open tab is listed in its row");
    assert_eq!((place.tab_index, place.tab_count), (0, 1));

    assert_eq!(engine.reap_terminating_ptys().finals.len(), 0);
    assert!(
        engine.closing_state(&first).is_some(),
        "it waits out the grace"
    );

    end_the_wait(engine);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].key.as_deref(), Some(key.as_str()));
    assert_eq!(finals[0].tone, StatusTone::Info);
    let grace = engine.individual_close_grace().as_secs();
    assert_eq!(
        finals[0].message,
        format!(
            "{label} did not exit within {grace} seconds, so dux force-stopped it. Anything \
             that was running in it is gone."
        )
    );
    assert_eq!(engine.closing_terminals().len(), 0);
    assert_eq!(engine.terminal_rows.get(&row).unwrap().tabs, vec![second]);
}

#[test]
fn a_terminal_that_exits_on_the_signal_leaves_with_a_success_final() {
    let mut fixture = fixture("exec cat");
    let engine = &mut fixture.engine;
    let (id, label) = engine.create_project_terminal("p1", 24, 80).unwrap();
    let row = engine.terminal_row_id(&id).unwrap().to_string();

    close_terminal(engine, &id);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        crate::engine::closed_terminal_notice(&label).message()
    );
    assert!(engine.terminal_rows.get(&row).is_none());
}

#[test]
fn closing_a_closing_terminal_again_is_the_retry() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (id, label) = ready(engine.create_standalone_terminal(24, 80), engine);
    let key = format!("close-pty:{id}");
    engine
        .apply_wire_recorded(
            WireCommand::DeleteTerminal {
                terminal_id: id.clone(),
                force: false,
            },
            OperationKind::TerminalClose,
        )
        .expect("close");
    let deadline = engine.terminating_ptys[0].deadline;

    let again = engine
        .apply_wire_recorded(
            WireCommand::DeleteTerminal {
                terminal_id: id.clone(),
                force: false,
            },
            OperationKind::TerminalClose,
        )
        .expect("a close of a closing terminal is not in the way of the first");
    let said = again.status.expect("answered");
    assert_eq!(said.tone, "warning");
    assert!(said.message.contains("already closing"), "{}", said.message);
    assert_eq!(
        engine.terminating_ptys[0].deadline, deadline,
        "nothing changed"
    );

    let forced = engine
        .apply_wire_recorded(
            WireCommand::DeleteTerminal {
                terminal_id: id.clone(),
                force: true,
            },
            OperationKind::TerminalClose,
        )
        .expect("the forced retry is admitted");
    let said = forced.status.expect("answered");
    assert_eq!(said.tone, "busy");
    assert_eq!(said.key.as_deref(), Some(key.as_str()));
    assert_eq!(said.message, format!("Force-stopping {label}…"));

    let finals = engine.reap_terminating_ptys().finals;
    assert!(engine.closing_state(&id).is_none(), "gone at the next reap");
    let finals: Vec<StatusUpdate> = finals.into_iter().map(status_of).collect();
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        format!("Force-stopped {label}. Anything that was running in it is gone.")
    );
}

#[test]
fn closing_a_row_closes_its_open_tabs_and_forces_its_closing_ones_only_when_asked() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (a, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    let (b, _) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    close_terminal(engine, &a);
    let deadline_of = |engine: &Engine, id: &str| {
        engine
            .terminating_ptys
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.deadline)
    };
    let a_deadline = deadline_of(engine, &a);

    let said = statuses(
        engine
            .apply(Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: false,
            })
            .unwrap(),
    );

    assert_eq!(said.len(), 1, "{said:?}");
    let row_key = format!("close-terminal-row:{row}");
    assert_eq!(said[0].key.as_deref(), Some(row_key.as_str()));
    assert_eq!(said[0].tone, StatusTone::Busy);
    assert_eq!(
        deadline_of(engine, &a),
        a_deadline,
        "the closing tab is left"
    );
    assert!(engine.closing_state(&b).is_some());
    assert!(engine.terminal_row_is_closing(&row));
    assert!(engine.terminal_rows.get(&row).is_some(), "the row stays");

    let said = statuses(
        engine
            .apply(Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: false,
            })
            .unwrap(),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].message.contains("already closing"), "{said:?}");

    let said = statuses(
        engine
            .apply(Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: true,
            })
            .unwrap(),
    );
    assert_eq!(said.len(), 2, "one busy per close it forced: {said:?}");
    let finals = reap_all(engine);

    let mut keys: Vec<&str> = finals.iter().filter_map(|f| f.key.as_deref()).collect();
    keys.sort_unstable();
    let a_key = format!("close-pty:{a}");
    let mut expected = vec![a_key.as_str(), row_key.as_str()];
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert!(finals.iter().all(|f| f.tone == StatusTone::Info));
    assert!(engine.terminal_rows.get(&row).is_none());
}

#[test]
fn a_row_counts_only_its_open_tabs_against_the_tab_limit() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    engine.config.ui.agent_tabs_max = 2;
    let (a, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    ready(engine.create_terminal_row_tab(&row, 24, 80), engine);

    close_terminal(engine, &a);

    ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    end_the_wait(engine);
    reap_all(engine);
}

#[test]
fn a_closing_agent_terminal_belongs_to_its_agents_row() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (id, _) = ready(engine.create_companion_terminal("s1", 24, 80), engine);

    close_terminal(engine, &id);

    assert!(engine.closing_state(&id).is_some());
    assert_eq!(engine.pty_row(&id), RowKey::Agent("s1".to_string()));
    end_the_wait(engine);
    reap_all(engine);
}

/// Agent `s1` with its first tab dormant and an extra `t2` running.
fn agent_with_a_running_extra_tab(fixture: &mut Fixture) {
    let engine = &mut fixture.engine;
    let tab = sample_tab("t2", "s1", "claude", 1);
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new("t2"), tab);
    engine
        .providers
        .insert(TabId::new("t2"), stubborn_provider(fixture.dir.path()));
    engine.sessions[0].status = SessionStatus::Active;
}

#[test]
fn a_closed_tab_has_no_stored_row_and_is_closing_until_its_program_exits() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    let created_ms = engine.agent_tabs[crate::ids::TabIdRef::new("t2")]
        .created_at
        .timestamp_millis();

    let outcome = engine.close_tab("s1", "t2").expect("close");

    let busy = outcome.closing.expect("its program is shutting down");
    assert_eq!(busy.key, "close-pty:t2");
    assert!(engine.status_op_is_live("close-pty:t2"));
    assert!(outcome.detached, "its last running tab is closing");
    assert_eq!(engine.sessions[0].status, SessionStatus::Detached);
    assert!(
        !engine
            .agent_tabs
            .contains_key(crate::ids::TabIdRef::new("t2"))
    );
    assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 1);
    assert_eq!(
        engine.closing_tabs_of("s1"),
        vec![(
            "t2",
            &ClosingTab {
                session_id: "s1".to_string(),
                position: 1,
                provider: ProviderKind::new("claude"),
                created_ms,
            }
        )]
    );
    assert!(matches!(
        engine.closing_state("t2"),
        Some(ClosingShell::Tab(_))
    ));
    assert_eq!(engine.pty_row("t2"), RowKey::Agent("s1".to_string()));
    assert!(
        engine.close_tab("s1", "s1-slot").is_err(),
        "the only real tab left is still not closed"
    );

    let again = engine
        .apply_wire(WireCommand::CloseAgentTab {
            session_id: "s1".to_string(),
            tab_id: "t2".to_string(),
            force: false,
        })
        .expect("answered");
    let said = again.status.expect("a sentence");
    assert!(said.message.contains("already closing"), "{}", said.message);
    assert_eq!(said.tone, "warning", "the tone every surface says it in");
    assert!(engine.closing_state("t2").is_some());

    end_the_wait(engine);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].key.as_deref(), Some("close-pty:t2"));
    assert_eq!(finals[0].tone, StatusTone::Info);
    let grace = engine.individual_close_grace().as_secs();
    assert_eq!(
        finals[0].message,
        format!(
            "Closed the Claude 2 tab. Its program did not exit within {grace} seconds, so dux \
             force-stopped it. Anything that was running in the tab is gone.{DETACHED}"
        )
    );
    assert_eq!(engine.closing_tabs_of("s1").len(), 0);
}

#[test]
fn closing_the_first_tab_hands_the_first_place_over_at_the_close() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    let slot = stubborn_provider(fixture.dir.path());
    engine.providers.insert(TabId::new("s1-slot"), slot);

    let outcome = engine.close_tab("s1", "s1-slot").expect("close");

    assert_eq!(outcome.promoted, Some(TabId::new("t2")));
    assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t2");
    assert!(!outcome.detached);
    let closing = engine.closing_tabs_of("s1");
    assert_eq!(closing.len(), 1);
    assert_eq!(closing[0].0, "s1-slot");
    assert_eq!(closing[0].1.position, 0);

    engine.providers.remove(crate::ids::TabIdRef::new("t2"));
    end_the_wait(engine);
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert!(
        finals[0].message.contains("took its place"),
        "{}",
        finals[0].message
    );
}

#[test]
fn only_a_persons_own_close_makes_a_closing_record() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    ready(engine.create_companion_terminal("s1", 24, 80), engine);
    let (project_terminal, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine
        .terminal_row_id(&project_terminal)
        .unwrap()
        .to_string();

    engine.begin_close_session_terminals("s1");
    engine.begin_close_project_terminals("p1");
    engine.begin_detach_session("s1");

    assert_eq!(engine.terminating_ptys.len(), 3);
    assert_eq!(engine.closing_terminals().len(), 0);
    assert_eq!(engine.closing_tabs_of("s1").len(), 0);
    assert!(engine.terminal_rows.get(&row).is_none());
    end_the_wait(engine);
    reap_all(engine);
}

#[test]
fn a_rows_open_tabs_reorder_around_a_closing_one() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (a, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    let (b, _) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    let (c, _) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    close_terminal(engine, &b);

    engine
        .apply(Command::ReorderTerminalRowTabs {
            row_id: row.clone(),
            terminal_ids: vec![c.clone(), a.clone()],
        })
        .expect("the open tabs are the whole order a surface can send");

    assert_eq!(engine.terminal_rows.get(&row).unwrap().tabs, vec![c, b, a]);
    end_the_wait(engine);
    reap_all(engine);
}

fn force_close_terminal(engine: &mut Engine, id: &str) -> Vec<StatusUpdate> {
    statuses(
        engine
            .apply(Command::DeleteTerminal {
                terminal_id: id.to_string(),
                force: true,
            })
            .expect("close"),
    )
}

/// Reap until only `left` programs are terminating.
fn reap_until(engine: &mut Engine, left: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.terminating_ptys.len() > left {
        assert!(Instant::now() < deadline, "never reaped");
        assert_eq!(
            engine.reap_terminating_ptys().finals.len(),
            0,
            "the row's close waits"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn set_shell(engine: &mut Engine, shell: &str) {
    engine.config.terminal.args = vec!["-c".to_string(), shell.to_string()];
}

#[test]
fn a_closing_tab_closed_again_with_force_is_gone_at_the_next_reap() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    engine.close_tab("s1", "t2").expect("close");

    let forced = engine
        .apply_wire(WireCommand::CloseAgentTab {
            session_id: "s1".to_string(),
            tab_id: "t2".to_string(),
            force: true,
        })
        .expect("answered");

    let said = forced.status.expect("a sentence");
    assert_eq!(said.tone, "busy");
    assert_eq!(said.key.as_deref(), Some("close-pty:t2"));
    let finals: Vec<StatusUpdate> = engine
        .reap_terminating_ptys()
        .finals
        .into_iter()
        .map(status_of)
        .collect();
    assert!(
        engine.closing_state("t2").is_none(),
        "gone at the next reap"
    );
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        format!(
            "Closed the Claude 2 tab. dux force-stopped its program. Anything that was running \
             in the tab is gone.{DETACHED}"
        )
    );
}

/// One press of the agent's Force stop says how its closing tab ended once,
/// in its own count: the tab's close ends its record with a sentence no
/// surface shows.
#[test]
fn force_stopping_an_agent_reaches_its_closing_tab_and_says_so_once() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    engine.close_tab("s1", "t2").expect("close");

    let outcome = engine.force_detach_session("s1");

    assert!(
        matches!(
            outcome,
            crate::engine::ForceDetachOutcome::Stopped { stopped: 1, .. }
        ),
        "{outcome:?}"
    );
    let finals: Vec<EventReaction> = engine
        .reap_terminating_ptys()
        .finals
        .into_iter()
        .map(ResolvedFinal::into_reaction)
        .collect();
    assert!(
        engine.closing_state("t2").is_none(),
        "gone at the next reap"
    );
    let [EventReaction::Status(status)] = finals.as_slice() else {
        panic!("the close ends its record with a sentence: {finals:?}");
    };
    assert_eq!(status.key.as_deref(), Some("close-pty:t2"));
    assert_eq!(
        status.message,
        "The agent was force-stopped, and its closing Claude 2 tab went with it."
    );
    assert_eq!(
        status.quiet_on,
        crate::statusline::QuietSurfaces::BOTH,
        "no surface shows a second sentence: {status:?}"
    );
}

/// A closing tab whose program already exited by itself when the agent's
/// Force stop came is not counted as force-stopped, and its close says it
/// closed cleanly.
#[test]
fn force_stopping_an_agent_does_not_claim_a_closing_tab_that_already_exited() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let tab = sample_tab("t2", "s1", "claude", 1);
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new("t2"), tab);
    engine
        .providers
        .insert(TabId::new("t2"), quick_provider(fixture.dir.path()));
    engine.sessions[0].status = SessionStatus::Active;
    engine.close_tab("s1", "t2").expect("close");
    wait_until_exited(engine, "t2");

    let outcome = engine.force_detach_session("s1");

    assert!(
        matches!(
            outcome,
            crate::engine::ForceDetachOutcome::NotRunning { .. }
        ),
        "nothing was force-stopped: {outcome:?}"
    );
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        format!("Closed the Claude 2 tab.{DETACHED}")
    );
}

#[test]
fn deleting_an_agent_force_stops_its_closing_tab_and_terminal_and_its_worktree_wait_ends() {
    use crate::engine::test_support::{agent_worktree, repo};
    let (mut engine, tmp) = test_engine();
    engine.config.shutdown_timeout_seconds = 30;
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    let session = engine.sessions.last().expect("the agent").clone();
    engine.session_store.create_session(&session).unwrap();
    let tab = sample_tab("t2", "s-agent", "claude", 1);
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new("t2"), tab);
    engine
        .providers
        .insert(TabId::new("t2"), stubborn_provider(&worktree));
    engine.sessions.last_mut().unwrap().status = SessionStatus::Active;
    engine.config.terminal.command = "sh".to_string();
    set_shell(&mut engine, STUBBORN);
    engine.close_tab("s-agent", "t2").expect("close the tab");
    let (terminal, terminal_label) =
        ready(engine.create_companion_terminal("s-agent", 24, 80), &engine);
    close_terminal(&mut engine, &terminal);
    set_shell(&mut engine, "exec cat");
    let (open, _) = engine
        .create_companion_terminal("s-agent", 24, 80)
        .expect("an open terminal");

    let outcome =
        engine.begin_delete_session("s-agent", crate::engine::WorktreeOnDelete::Remove, None);

    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "the removal waits for the agent's programs"
    );
    assert!(
        engine.closing_state(&open).is_none(),
        "its open terminal leaves with it and is never shown closing"
    );
    let now = Instant::now();
    for id in ["t2", terminal.as_str()] {
        let entry = engine
            .terminating_ptys
            .iter()
            .find(|entry| entry.id == id)
            .expect("still terminating");
        assert!(entry.deadline <= now, "{id} is force-stopped at once");
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut removals = 0;
    let mut finals = Vec::new();
    while !engine.terminating_ptys.is_empty() {
        assert!(Instant::now() < deadline, "never reaped");
        let reaped = engine.reap_terminating_ptys();
        removals += reaped.removals.len();
        finals.extend(reaped.finals.into_iter().map(ResolvedFinal::into_reaction));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(removals, 1, "the worktree's removal may run");
    // The delete says how it ended on the surfaces; each close still ends a
    // record that follows it, such as a waited `dux agents tabs rm`, with a
    // sentence of its own.
    let mut ended: Vec<(String, String)> = finals
        .into_iter()
        .map(|reaction| match reaction {
            EventReaction::Status(status) => {
                assert_eq!(status.tone, StatusTone::Info, "{status:?}");
                assert_eq!(
                    status.quiet_on,
                    crate::statusline::QuietSurfaces::BOTH,
                    "no surface shows it: {status:?}"
                );
                (status.key.expect("keyed"), status.message)
            }
            other => panic!("each close ends its record with a sentence: {other:?}"),
        })
        .collect();
    ended.sort_unstable();
    let mut expected = vec![
        (
            "close-pty:t2".to_string(),
            "The agent was deleted, and its closing Claude 2 tab went with it.".to_string(),
        ),
        (
            format!("close-pty:{terminal}"),
            format!(
                "The agent was deleted, and {terminal_label}, which was closing, went with it."
            ),
        ),
    ];
    expected.sort_unstable();
    assert_eq!(ended, expected);
}

#[test]
fn removing_a_project_takes_its_terminals_along_and_a_closing_ones_close_still_ends() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    let (open, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&open).unwrap().to_string();
    let (closing, label) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    close_terminal(engine, &closing);
    engine.close_tab("s1", "t2").expect("close the tab");

    engine
        .apply(Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1".to_string(),
        })
        .expect("removed");

    assert_eq!(
        engine.closing_terminals().len(),
        0,
        "it left with its project"
    );
    assert!(engine.terminal_rows.get(&row).is_none());
    let now = Instant::now();
    let t2 = engine
        .terminating_ptys
        .iter()
        .find(|entry| entry.id == "t2")
        .expect("still terminating");
    assert!(
        t2.deadline <= now,
        "its agent's closing tab is force-stopped"
    );
    end_the_wait(engine);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut finals = Vec::new();
    while !engine.terminating_ptys.is_empty() {
        assert!(Instant::now() < deadline, "never reaped");
        finals.extend(
            engine
                .reap_terminating_ptys()
                .finals
                .into_iter()
                .map(ResolvedFinal::into_reaction),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let grace = engine.individual_close_grace().as_secs();
    let closing_key = format!("close-pty:{closing}");
    let closing_said = format!(
        "{label} did not exit within {grace} seconds, so dux force-stopped it. Anything that \
         was running in it is gone."
    );
    let mut said: Vec<(String, Option<String>)> = finals
        .into_iter()
        .map(|reaction| match reaction {
            EventReaction::Status(status) => (status.key.expect("keyed"), Some(status.message)),
            EventReaction::ClearStatus(key) => (key, None),
            other => panic!("a final, got {other:?}"),
        })
        .collect();
    said.sort();
    let mut expected = vec![
        (closing_key, Some(closing_said)),
        // Its agent went with the project, which says so; the tab's close
        // that removal force-stopped ends its record with a sentence no
        // surface shows.
        (
            "close-pty:t2".to_string(),
            Some("The agent was deleted, and its closing Claude 2 tab went with it.".to_string()),
        ),
    ];
    expected.sort();
    assert_eq!(said, expected);
}

#[test]
fn a_quit_waits_for_a_closing_shell_then_force_stops_it_and_counts_it_nowhere() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (closing, _) = ready(engine.create_standalone_terminal(24, 80), engine);
    close_terminal(engine, &closing);
    set_shell(engine, "exec cat");
    engine
        .create_standalone_terminal(24, 80)
        .expect("an open one");
    let grace = Duration::from_millis(400);

    let started = Instant::now();
    let report = engine.shutdown_children_waiting(grace, None, || {});

    assert!(started.elapsed() >= grace, "the quit waits for it");
    assert_eq!((report.agents_total, report.terminals_total), (0, 1));
    assert!(!report.timed_out, "{report:?}");
    let entry = &engine.terminating_ptys[0];
    assert_eq!(entry.id, closing);
    assert!(
        entry.deadline <= Instant::now(),
        "force-stopped after the wait"
    );
}

#[test]
fn a_quit_with_only_a_closing_shell_still_waits_for_it() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (closing, label) = ready(engine.create_standalone_terminal(24, 80), engine);
    close_terminal(engine, &closing);
    let grace = Duration::from_millis(400);

    let started = Instant::now();
    let report = engine.shutdown_children_waiting(grace, None, || {});

    assert!(started.elapsed() >= grace, "the quit waits for it");
    assert_eq!((report.agents_total, report.terminals_total), (0, 0));
    assert!(
        engine.terminating_ptys[0].deadline <= Instant::now(),
        "force-stopped after the wait"
    );
    // The kill lands before the reaper looks, so only the mark on its close
    // keeps the final from calling it a clean exit.
    wait_until_exited(engine, &closing);
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info, "{finals:?}");
    assert!(
        finals[0]
            .message
            .starts_with(&format!("Force-stopped {label}.")),
        "{}",
        finals[0].message
    );
}

#[test]
fn a_quit_waits_for_and_force_stops_a_closing_terminal_whose_project_was_removed() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (closing, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    close_terminal(engine, &closing);
    engine
        .apply(Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1".to_string(),
        })
        .expect("removed");
    assert!(engine.closing_state(&closing).is_none(), "no longer drawn");
    let grace = Duration::from_millis(400);

    assert_eq!(engine.closing_programs_left().terminals, 1);
    let started = Instant::now();
    engine.shutdown_children_waiting(grace, None, || {});

    assert!(started.elapsed() >= grace, "the quit waits for it");
    let entry = &engine.terminating_ptys[0];
    assert_eq!(entry.id, closing);
    assert!(
        entry.deadline <= Instant::now(),
        "force-stopped by the quit"
    );
    wait_until_exited(engine, &closing);
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info, "{finals:?}");
}

#[test]
fn a_quit_ends_its_wait_when_the_closing_shell_exits() {
    let mut fixture =
        fixture("trap 'sleep 0.3; exit 0' TERM HUP; echo ready; while :; do sleep 0.05; done");
    let engine = &mut fixture.engine;
    let (closing, _) = ready(engine.create_standalone_terminal(24, 80), engine);
    close_terminal(engine, &closing);

    let started = Instant::now();
    engine.shutdown_children_waiting(Duration::from_secs(10), None, || {});

    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(200),
        "returned after {waited:?}, before the shell's trap let it exit"
    );
    assert!(waited < Duration::from_secs(5), "waited {waited:?}");
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(
        finals[0].tone,
        StatusTone::Info,
        "it exited by itself: {finals:?}"
    );
}

#[test]
fn forcing_a_closing_terminal_that_already_exited_does_not_say_force_stopped() {
    let mut fixture = fixture("echo ready; exec cat");
    let engine = &mut fixture.engine;
    let (alone, label) = ready(engine.create_standalone_terminal(24, 80), engine);
    close_terminal(engine, &alone);
    wait_until_exited(engine, &alone);

    let said = force_close_terminal(engine, &alone);

    assert!(
        !said[0].message.contains("Force-stopping"),
        "{}",
        said[0].message
    );
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info, "{finals:?}");
    assert!(
        finals[0].message.starts_with(&format!("Closed {label}.")),
        "{}",
        finals[0].message
    );
}

#[test]
fn a_forced_row_close_does_not_say_force_stopped_of_a_tab_that_already_exited() {
    let mut fixture = fixture("echo ready; exec cat");
    let engine = &mut fixture.engine;
    let (a, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    close_terminal(engine, &a);
    wait_until_exited(engine, &a);

    engine
        .apply(Command::DeleteTerminalRow {
            row_id: row,
            force: true,
        })
        .expect("closed");

    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info, "{finals:?}");
}

#[test]
fn deleting_an_agent_through_its_command_makes_no_closing_record_of_its_live_tab() {
    use crate::engine::test_support::{agent_worktree, repo};
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    let session = engine.sessions.last().expect("the agent").clone();
    engine.session_store.create_session(&session).unwrap();
    let tab = sample_tab("t2", "s-agent", "claude", 1);
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new("t2"), tab);
    engine
        .providers
        .insert(TabId::new("t2"), stubborn_provider(&worktree));
    engine.sessions.last_mut().unwrap().status = SessionStatus::Active;

    engine
        .apply(Command::BeginDeleteSession {
            session_id: "s-agent".to_string(),
            delete_worktree: false,
            delete_branch: None,
            branches: None,
            delete_folder: None,
        })
        .expect("delete begins");

    assert!(
        engine.terminating_ptys.iter().any(|entry| entry.id == "t2"),
        "test premise: its live tab is stopping"
    );
    assert!(engine.closing_state("t2").is_none());
    assert_eq!(engine.closing_tabs_of("s-agent").len(), 0);
    assert_eq!(engine.pending_closes.len(), 0);
    end_the_wait(&mut engine);
    reap_all(&mut engine);
}

#[test]
fn removing_a_project_through_its_command_makes_no_closing_record_of_a_live_tab() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    let (open, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);

    engine
        .apply(Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1".to_string(),
        })
        .expect("removed");

    assert!(
        engine.terminating_ptys.iter().any(|entry| entry.id == "t2"),
        "test premise: its agent's live tab is stopping"
    );
    assert!(engine.closing_state("t2").is_none());
    assert!(engine.closing_state(&open).is_none());
    assert_eq!(engine.closing_terminals().len(), 0);
    assert_eq!(engine.pending_closes.len(), 0);
    end_the_wait(engine);
    reap_all(engine);
}

#[test]
fn closing_one_of_several_running_tabs_says_the_others_still_run() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    engine
        .providers
        .insert(TabId::new("s1-slot"), stubborn_provider(fixture.dir.path()));

    let outcome = engine.close_tab("s1", "t2").expect("close");

    assert!(!outcome.detached);
    assert_eq!(
        outcome.closed,
        "Closed the Claude 2 tab. The agent's other tabs are still running."
    );
    end_the_wait(engine);
    let finals = reap_all(engine);
    assert_eq!(
        finals[0].message,
        format!(
            "Closed the Claude 2 tab. Its program did not exit within {} seconds, so dux \
             force-stopped it. Anything that was running in the tab is gone. The agent's other \
             tabs are still running.",
            engine.individual_close_grace().as_secs()
        )
    );
}

#[test]
fn closing_the_last_running_tab_says_the_agent_detached_and_can_be_reopened() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;

    let outcome = engine.close_tab("s1", "t2").expect("close");

    assert!(outcome.detached);
    assert_eq!(
        outcome.closed,
        format!("Closed the Claude 2 tab.{DETACHED}")
    );
    end_the_wait(engine);
    reap_all(engine);
}

#[test]
fn a_closing_terminal_keeps_its_last_output_time_as_it_was_closed() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (id, _) = ready(engine.create_standalone_terminal(24, 80), engine);
    let printed = chrono::Utc::now() - chrono::Duration::minutes(5);
    engine.terminal_activity_at.insert(id.clone(), printed);

    close_terminal(engine, &id);

    let (_, closing) = engine.closing_terminals()[0];
    assert_eq!(closing.updated_at, printed);
    end_the_wait(engine);
    reap_all(engine);
}

#[test]
fn a_row_whose_every_tab_is_closing_takes_no_new_tab() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (a, a_label) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    let (b, _) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    engine
        .apply(Command::DeleteTerminalRow {
            row_id: row.clone(),
            force: false,
        })
        .unwrap();

    let refused = engine
        .create_terminal_row_tab(&row, 24, 80)
        .expect_err("a closing row takes no tab");

    assert_eq!(
        refused.to_string(),
        format!(
            "\"{a_label}\" is closing, so dux did not open another tab in it. Open a \
             new terminal instead."
        )
    );
    assert_eq!(engine.terminal_rows.get(&row).unwrap().tabs, vec![a, b]);
    assert_eq!(engine.pending_closes.len(), 1);
    end_the_wait(engine);
    assert_eq!(reap_all(engine).len(), 1);
}

#[test]
fn the_name_of_a_row_whose_first_tab_is_closing() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (a, _) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    let (b, b_label) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);

    close_terminal(engine, &a);
    assert_eq!(
        engine.terminal_row_name(&row),
        b_label,
        "its first open tab"
    );
    close_terminal(engine, &b);
    assert_eq!(
        engine.terminal_row_name(&row),
        b_label,
        "the name it had when it became closing"
    );

    end_the_wait(engine);
    reap_all(engine);
}

/// A row of terminal `a` running `cat`, which exits on the close's signal, and
/// a stubborn `b`, closed together; answers the row's name and `b`.
fn row_of_a_quick_and_a_stubborn_tab_closed(engine: &mut Engine) -> (String, String) {
    set_shell(engine, "exec cat");
    let (a, _) = engine.create_project_terminal("p1", 24, 80).unwrap();
    let row = engine.terminal_row_id(&a).unwrap().to_string();
    set_shell(engine, STUBBORN);
    let (b, _) = ready(engine.create_terminal_row_tab(&row, 24, 80), engine);
    let name = engine.terminal_row_name(&row);
    engine
        .apply(Command::DeleteTerminalRow {
            row_id: row,
            force: false,
        })
        .unwrap();
    (name, b)
}

#[test]
fn a_row_close_says_the_deadline_force_stopped_only_the_tab_it_did() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (name, _) = row_of_a_quick_and_a_stubborn_tab_closed(engine);
    reap_until(engine, 1);

    end_the_wait(engine);
    let finals = reap_all(engine);

    let grace = engine.individual_close_grace().as_secs();
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        format!(
            "Closed {name} and its other tab. 1 of their shells did not exit within {grace} \
             seconds, so dux force-stopped it. Anything that was running in them is gone."
        )
    );
}

#[test]
fn a_row_close_says_a_person_force_stopped_only_the_tab_they_did() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (name, b) = row_of_a_quick_and_a_stubborn_tab_closed(engine);
    reap_until(engine, 1);

    force_close_terminal(engine, &b);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(
        finals[0].message,
        format!(
            "Closed {name} and its other tab, and dux force-stopped 1 of their shells. \
             Anything that was running in them is gone."
        )
    );
}

#[test]
fn forcing_a_closing_terminal_whose_close_was_lost_still_answers() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (id, label) = ready(engine.create_standalone_terminal(24, 80), engine);
    close_terminal(engine, &id);
    engine.pending_closes.clear();

    let said = force_close_terminal(engine, &id);

    let key = format!("close-pty:{id}");
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].tone, StatusTone::Busy);
    assert_eq!(said[0].key.as_deref(), Some(key.as_str()));
    let finals = reap_all(engine);
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].key.as_deref(), Some(key.as_str()));
    assert!(
        finals[0]
            .message
            .starts_with(&format!("Force-stopped {label}.")),
        "{}",
        finals[0].message
    );
}

/// Agent `s1` with its first tab and extras `t2` and `t3` all on Claude,
/// created in that order, the extras running.
fn agent_with_three_claude_tabs(fixture: &mut Fixture) {
    agent_with_a_running_extra_tab(fixture);
    let engine = &mut fixture.engine;
    let start = engine.sessions[0].created_at;
    let t2 = engine
        .agent_tabs
        .get_mut(crate::ids::TabIdRef::new("t2"))
        .expect("t2");
    t2.created_at = start + chrono::Duration::seconds(1);
    let mut t3 = sample_tab("t3", "s1", "claude", 2);
    t3.created_at = start + chrono::Duration::seconds(2);
    engine.session_store.insert_agent_tab(&t3).unwrap();
    engine.agent_tabs.insert(TabId::new("t3"), t3);
    engine
        .providers
        .insert(TabId::new("t3"), stubborn_provider(fixture.dir.path()));
}

fn strip_labels(engine: &Engine) -> Vec<(String, String)> {
    engine
        .tab_strip_labels(crate::ids::SessionIdRef::new("s1"))
        .into_iter()
        .map(|(id, label)| (id.into_string(), label))
        .collect()
}

#[test]
fn a_closing_tab_keeps_its_number_and_so_do_the_tabs_after_it() {
    let mut fixture = fixture(STUBBORN);
    agent_with_three_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;

    engine.close_tab("s1", "t2").expect("close");

    let numbered = vec![
        ("s1-slot".to_string(), "claude".to_string()),
        ("t2".to_string(), "claude 2".to_string()),
        ("t3".to_string(), "claude 3".to_string()),
    ];
    assert_eq!(strip_labels(engine), numbered);
    assert_eq!(
        engine.closing_prose_parts("t2"),
        Some((
            crate::closing_prose::ClosingKind::Tab,
            "Claude 2".to_string()
        ))
    );
    let spine = engine.spine();
    assert_eq!(spine.sessions[0].closing_tabs[0].label, "claude 2");
    let said = engine.already_closing_status("t2").expect("it is closing");
    assert_eq!(said.tone, StatusTone::Warning);
    assert!(
        said.message.starts_with("The Claude 2 tab"),
        "{}",
        said.message
    );

    end_the_wait(engine);
    let finals = reap_all(engine);
    assert_eq!(
        strip_labels(engine),
        vec![
            ("s1-slot".to_string(), "claude".to_string()),
            ("t3".to_string(), "claude 2".to_string()),
        ],
        "the tabs renumber once the closing one leaves"
    );
    assert!(
        finals[0]
            .message
            .starts_with("Closed one Claude tab that was closing."),
        "the open tab now holds its number: {}",
        finals[0].message
    );
    assert!(
        !finals[0].message.contains("Claude 2"),
        "{}",
        finals[0].message
    );
}

/// A close's final says the agent detached only while it still is: one
/// reopened since says nothing about it.
#[test]
fn a_closes_final_leaves_out_a_detach_the_agent_was_reopened_from() {
    let mut fixture = fixture(STUBBORN);
    agent_with_a_running_extra_tab(&mut fixture);
    let engine = &mut fixture.engine;
    let outcome = engine.close_tab("s1", "t2").expect("close");
    assert!(outcome.detached);

    engine
        .providers
        .insert(TabId::new("s1-slot"), stubborn_provider(fixture.dir.path()));
    end_the_wait(engine);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(
        finals[0].message,
        format!(
            "Closed the Claude 2 tab. Its program did not exit within {} seconds, so dux \
             force-stopped it. Anything that was running in the tab is gone.",
            engine.individual_close_grace().as_secs()
        )
    );
}

/// A tab whose program exited by itself before its agent went says only that
/// it closed: the agent it would describe is gone.
#[test]
fn a_closes_final_says_nothing_of_an_agent_that_is_gone() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let tab = sample_tab("t2", "s1", "claude", 1);
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new("t2"), tab);
    engine
        .providers
        .insert(TabId::new("t2"), quick_provider(fixture.dir.path()));
    engine.sessions[0].status = SessionStatus::Active;
    engine.close_tab("s1", "t2").expect("close");
    wait_until_exited(engine, "t2");

    engine
        .apply(Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1".to_string(),
        })
        .expect("removed");
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Info);
    assert_eq!(finals[0].message, "Closed the Claude 2 tab.");
}

/// [`agent_with_three_claude_tabs`] and a fourth Claude tab `t4`, running.
fn agent_with_four_claude_tabs(fixture: &mut Fixture) {
    agent_with_three_claude_tabs(fixture);
    let engine = &mut fixture.engine;
    let mut t4 = sample_tab("t4", "s1", "claude", 3);
    t4.created_at = engine.sessions[0].created_at + chrono::Duration::seconds(3);
    engine.session_store.insert_agent_tab(&t4).unwrap();
    engine.agent_tabs.insert(TabId::new("t4"), t4);
    engine
        .providers
        .insert(TabId::new("t4"), stubborn_provider(fixture.dir.path()));
}

/// Reap closing program `id` alone, as its wait ending would, and answer the
/// finals of the reap.
fn reap_one(engine: &mut Engine, id: &str) -> Vec<StatusUpdate> {
    for entry in &mut engine.terminating_ptys {
        if entry.id == id {
            entry.deadline = Instant::now();
        }
    }
    let finals = engine
        .reap_terminating_ptys()
        .finals
        .into_iter()
        .map(status_of)
        .collect();
    assert!(engine.closing_state(id).is_none(), "{id} is reaped");
    finals
}

/// A close's final never names its tab by a number an open tab holds as it
/// is said: the older closing tab left first, so the younger one took its
/// number, and once the younger one leaves the open tab after them takes it.
#[test]
fn a_closes_final_names_no_tab_by_a_number_an_open_tab_holds_as_it_ends() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.close_tab("s1", "t2").expect("close t2");
    engine.close_tab("s1", "t3").expect("close t3");
    reap_one(engine, "t2");
    assert_eq!(
        strip_labels(engine),
        vec![
            ("s1-slot".to_string(), "claude".to_string()),
            ("t3".to_string(), "claude 2".to_string()),
            ("t4".to_string(), "claude 3".to_string()),
        ]
    );

    let finals = reap_one(engine, "t3");

    assert_eq!(
        strip_labels(engine),
        vec![
            ("s1-slot".to_string(), "claude".to_string()),
            ("t4".to_string(), "claude 2".to_string()),
        ]
    );
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert!(
        finals[0]
            .message
            .starts_with("Closed one Claude tab that was closing."),
        "{}",
        finals[0].message
    );
    assert!(
        !finals[0].message.contains("Claude 2") && !finals[0].message.contains("Claude 3"),
        "{}",
        finals[0].message
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// The tab that took the first place is named in the final as the strip reads
/// it once the closed tab has left; the closed tab, whose name it took, is
/// named by its place alone.
#[test]
fn a_closes_final_names_the_new_first_tab_as_the_strip_reads_once_the_closed_one_left() {
    let mut fixture = fixture(STUBBORN);
    agent_with_three_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    let slot = stubborn_provider(fixture.dir.path());
    engine.providers.insert(TabId::new("s1-slot"), slot);
    engine.close_tab("s1", "t2").expect("close t2");
    let outcome = engine
        .close_tab("s1", "s1-slot")
        .expect("close the first tab");
    assert_eq!(outcome.promoted, Some(TabId::new("t3")));
    reap_one(engine, "t2");

    let finals = reap_one(engine, "s1-slot");

    assert_eq!(
        strip_labels(engine),
        vec![("t3".to_string(), "claude".to_string())]
    );
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert!(
        finals[0].message.starts_with(
            "Closed the agent's first tab. Claude took its place as the agent's first tab."
        ),
        "{}",
        finals[0].message
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// Two first tabs closed one after the other and reaped in one pass: the
/// first's final says the tab that took its place has gone too and names the
/// one that holds the place now, and the second's names it as the tab that
/// took its place, each by the names the strip reads once both have left.
#[test]
fn a_first_tabs_final_says_where_the_first_place_went_when_its_successor_left_too() {
    let mut fixture = fixture(STUBBORN);
    agent_with_three_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    let slot = stubborn_provider(fixture.dir.path());
    engine.providers.insert(TabId::new("s1-slot"), slot);
    let first = engine
        .close_tab("s1", "s1-slot")
        .expect("close the first tab");
    assert_eq!(first.promoted, Some(TabId::new("t2")));
    let second = engine
        .close_tab("s1", "t2")
        .expect("close the new first tab");
    assert_eq!(second.promoted, Some(TabId::new("t3")));

    end_the_wait(engine);
    let finals = reap_all(engine);

    assert_eq!(
        strip_labels(engine),
        vec![("t3".to_string(), "claude".to_string())]
    );
    let said = |key: &str| {
        finals
            .iter()
            .find(|status| status.key.as_deref() == Some(key))
            .map_or_else(
                || panic!("no final under {key}: {finals:?}"),
                |status| status.message.clone(),
            )
    };
    let first_said = said("close-pty:s1-slot");
    assert!(
        first_said.starts_with(
            "Closed the agent's first tab. The tab that took its place has closed too, and \
             Claude is the agent's first tab now."
        ),
        "{first_said}"
    );
    let second_said = said("close-pty:t2");
    assert!(
        second_said.starts_with(
            "Closed the first tab, Claude 2. Claude took its place as the agent's first tab."
        ),
        "{second_said}"
    );
}

/// A close's standing busy is said again under its key when a tab that left
/// before it renumbers its tab, so it names the tab as the strip reads now.
#[test]
fn a_closes_busy_names_its_tab_again_once_the_strip_renumbers() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.close_tab("s1", "t2").expect("close t2");
    let closing = engine.close_tab("s1", "t3").expect("close t3");
    assert_eq!(
        closing.closing.expect("t3 is closing").message.message(),
        "Closing the Claude 3 tab…"
    );
    for entry in &mut engine.terminating_ptys {
        if entry.id == "t2" {
            entry.deadline = Instant::now();
        }
    }

    let reaped = engine.reap_terminating_ptys();

    assert_eq!(reaped.finals.len(), 1, "{:?}", reaped.finals);
    let [busy] = reaped.busies.as_slice() else {
        panic!(
            "the waiting close's busy is said again: {:?}",
            reaped.busies
        );
    };
    assert_eq!(busy.tone, StatusTone::Busy);
    assert_eq!(busy.key.as_deref(), Some("close-pty:t3"));
    assert_eq!(busy.message, "Closing the Claude 2 tab…");
    assert!(
        engine.reap_terminating_ptys().busies.is_empty(),
        "nothing renumbered since"
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// The one busy the next reap says again, under close `key`'s key.
fn busy_said_again(engine: &mut Engine, key: &str) -> String {
    let reaped = engine.reap_terminating_ptys();
    let [busy] = reaped.busies.as_slice() else {
        panic!(
            "the waiting close's busy is said again: {:?}",
            reaped.busies
        );
    };
    assert_eq!(busy.tone, StatusTone::Busy);
    assert_eq!(busy.key.as_deref(), Some(key));
    busy.message.clone()
}

/// A stopped tab leaves at once, reaping nothing, and the close still
/// waiting names its tab as the strip renumbered.
#[test]
fn a_closes_busy_names_its_tab_again_once_a_stopped_tab_leaves() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.providers.remove(crate::ids::TabIdRef::new("t2"));
    engine.close_tab("s1", "t3").expect("close t3");

    let outcome = engine.close_tab("s1", "t2").expect("close t2");

    assert!(outcome.closing.is_none(), "t2 ran nothing");
    assert_eq!(
        busy_said_again(engine, "close-pty:t3"),
        "Closing the Claude 2 tab…"
    );
    assert!(
        engine.reap_terminating_ptys().busies.is_empty(),
        "nothing renumbered since"
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// A stopped tab that changes provider gives up its number, and the close
/// still waiting names its tab as the strip renumbered.
#[test]
fn a_closes_busy_names_its_tab_again_once_a_stopped_tab_changes_provider() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.providers.remove(crate::ids::TabIdRef::new("t2"));
    engine.close_tab("s1", "t3").expect("close t3");

    engine
        .change_tab_provider("s1", "t2", &ProviderKind::new("codex"))
        .expect("change t2's provider");

    assert_eq!(
        busy_said_again(engine, "close-pty:t3"),
        "Closing the Claude 2 tab…"
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// A tab that ran nothing closes at once, and its final names it by what it
/// was when the tab after it takes its number in the same moment.
#[test]
fn a_stopped_tabs_close_names_no_tab_by_a_number_an_open_tab_holds() {
    let mut fixture = fixture(STUBBORN);
    agent_with_three_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.providers.remove(crate::ids::TabIdRef::new("t2"));

    let outcome = engine.close_tab("s1", "t2").expect("close");

    assert!(outcome.closing.is_none(), "nothing to wait for");
    assert_eq!(
        strip_labels(engine),
        vec![
            ("s1-slot".to_string(), "claude".to_string()),
            ("t3".to_string(), "claude 2".to_string()),
        ]
    );
    assert!(
        outcome
            .closed
            .message()
            .starts_with("Closed one stopped Claude tab."),
        "{}",
        outcome.closed.message()
    );
    end_the_wait(engine);
    reap_all(engine);
}

/// Closing tabs keep the order they had in the strip, wherever the first tab
/// sits, and every reader of the strip places them the same way.
#[test]
fn closing_tabs_left_of_the_first_tab_keep_their_order() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    for (id, position) in [("t2", 0), ("t3", 1), ("t4", 3)] {
        engine
            .agent_tabs
            .get_mut(crate::ids::TabIdRef::new(id))
            .expect("a tab")
            .sort_order = position;
    }
    engine.slot_tab_positions.insert("s1".to_string(), 2);
    engine.close_tab("s1", "t2").expect("close t2");
    engine.close_tab("s1", "t3").expect("close t3");

    let strip: Vec<String> = engine
        .strip_tab_ids(crate::ids::SessionIdRef::new("s1"))
        .into_iter()
        .map(TabId::into_string)
        .collect();

    assert_eq!(strip, ["t2", "t3", "s1-slot", "t4"]);
    let spine = engine.spine();
    let placed: Vec<(&str, usize)> = spine.sessions[0]
        .closing_tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.open_tabs_before))
        .collect();
    assert_eq!(placed, [("t2", 0), ("t3", 0)]);
    end_the_wait(engine);
    reap_all(engine);
}

/// A closing tab whose place ties an open tab's sits after that tab on the
/// strip, and the workspace document counts that tab before it.
#[test]
fn a_closing_tab_tied_with_an_open_tabs_place_follows_it() {
    let mut fixture = fixture(STUBBORN);
    agent_with_four_claude_tabs(&mut fixture);
    let engine = &mut fixture.engine;
    engine.close_tab("s1", "t2").expect("close t2");
    engine
        .agent_tabs
        .get_mut(crate::ids::TabIdRef::new("t3"))
        .expect("t3")
        .sort_order = 1;

    let strip: Vec<String> = engine
        .strip_tab_ids(crate::ids::SessionIdRef::new("s1"))
        .into_iter()
        .map(TabId::into_string)
        .collect();

    assert_eq!(strip, ["s1-slot", "t3", "t2", "t4"]);
    let spine = engine.spine();
    let placed: Vec<(&str, usize)> = spine.sessions[0]
        .closing_tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.open_tabs_before))
        .collect();
    assert_eq!(placed, [("t2", 2)]);
    end_the_wait(engine);
    reap_all(engine);
}

/// The numbering both surfaces give an agent's open and closing tabs, from
/// the shared fixture: each case's strip is built on an agent, the tabs it
/// marks closing are closed, and the engine's strip labels are compared.
#[test]
fn the_shared_tab_label_fixture_holds() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tab_labels_cross_language.json");
    let raw = std::fs::read_to_string(&path).expect("fixture must be readable");
    let cases: serde_json::Value = serde_json::from_str(&raw).expect("fixture must parse");
    let cases = cases["cases"].as_array().expect("cases");
    assert!(cases.len() >= 5, "the fixture has lost its cases");
    for case in cases {
        let what = case["what"].as_str().expect("what");
        let mut fixture = fixture(STUBBORN);
        let ids = shared_fixture_strip(&mut fixture, case["strip"].as_array().expect("strip"));
        let engine = &mut fixture.engine;
        let expected: Vec<(String, String)> = ids
            .into_iter()
            .zip(case["labels"].as_array().expect("labels"))
            .map(|(id, label)| (id, label.as_str().expect("a label").to_string()))
            .collect();
        assert_eq!(strip_labels(engine), expected, "{what}");
    }
}

/// Agent `s1` with `strip`'s tabs in that order, its first open one the
/// agent's first tab, and the ones marked closing closed; answers their ids.
fn shared_fixture_strip(fixture: &mut Fixture, strip: &[serde_json::Value]) -> Vec<String> {
    let engine = &mut fixture.engine;
    let start = engine.sessions[0].created_at;
    let at = |ms: i64| start + chrono::Duration::milliseconds(ms);
    let mut ids = Vec::new();
    let mut closing = Vec::new();
    for (position, tab) in strip.iter().enumerate() {
        let provider = tab["provider"].as_str().expect("provider");
        let created_ms = tab["created_ms"].as_i64().expect("created_ms");
        let position = i64::try_from(position).expect("a position");
        let first_open = tab["closing"] == false && !ids.contains(&"s1-slot".to_string());
        let id = if first_open {
            engine.sessions[0].provider = ProviderKind::new(provider);
            engine.slot_tab_positions.insert("s1".to_string(), position);
            engine
                .slot_tab_created_ms
                .insert("s1".to_string(), at(created_ms).timestamp_millis());
            "s1-slot".to_string()
        } else {
            let id = format!("t{position}");
            let mut row = sample_tab(&id, "s1", provider, position);
            row.created_at = at(created_ms);
            engine.session_store.insert_agent_tab(&row).unwrap();
            engine.agent_tabs.insert(TabId::new(id.clone()), row);
            id
        };
        if tab["closing"] == true {
            engine
                .providers
                .insert(TabId::new(id.clone()), quick_provider(fixture.dir.path()));
            closing.push(id.clone());
        }
        ids.push(id);
    }
    for id in &closing {
        engine.close_tab("s1", id).expect("close");
        assert!(engine.closing_state(id).is_some(), "{id} is closing");
    }
    ids
}

#[test]
fn a_tab_named_by_its_provider_needs_no_article_whatever_the_name_starts_with() {
    use crate::engine::closing::{ClosedTabWas, FirstPlace, closed_tab_sentence};
    for provider in ["Opencode", "Claude", "Xcode agent"] {
        let closing = closed_tab_sentence(
            None,
            Some(provider),
            ClosedTabWas::Closing,
            FirstPlace::NotFirst,
        );
        assert_eq!(
            closing.message(),
            format!("Closed one {provider} tab that was closing.")
        );
        let stopped = closed_tab_sentence(
            None,
            Some(provider),
            ClosedTabWas::Stopped,
            FirstPlace::NotFirst,
        );
        assert_eq!(
            stopped.message(),
            format!("Closed one stopped {provider} tab.")
        );
    }
}

#[test]
fn a_closing_terminal_is_named_by_its_label_in_the_list_of_who_is_attached() {
    let mut fixture = fixture(STUBBORN);
    let engine = &mut fixture.engine;
    let (id, label) = ready(engine.create_project_terminal("p1", 24, 80), engine);
    close_terminal(engine, &id);
    assert!(engine.closing_state(&id).is_some());
    let blocker = |id: &str| crate::attachments::Blocker {
        surface: crate::attachments::Surface::Browser,
        device: None,
        address: None,
        verified: true,
        driving: true,
        target: crate::attachments::Target {
            kind: crate::attachments::TargetKind::Terminal,
            id: id.to_string(),
            agent: None,
        },
    };

    let entries = engine.attached_entries(&[blocker(&id), blocker("term-gone")]);

    assert_eq!(entries[0].target_label, label);
    assert!(!entries[0].target_is_id);
    assert_eq!(entries[1].target_label, "term-gone");
    assert!(entries[1].target_is_id);
}
