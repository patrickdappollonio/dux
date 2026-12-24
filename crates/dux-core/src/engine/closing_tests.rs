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
    assert!(!said[0].message.contains("stopped"), "{}", said[0].message);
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
    assert_eq!(finals[0].tone, StatusTone::Warning);
    let grace = engine.individual_close_grace().as_secs();
    assert!(
        finals[0]
            .message
            .contains(&format!("did not exit within {grace} seconds")),
        "{}",
        finals[0].message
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
    let (id, _) = ready(engine.create_standalone_terminal(24, 80), engine);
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
    assert_eq!(said.tone, "info");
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

    let finals = engine.reap_terminating_ptys().finals;
    assert!(engine.closing_state(&id).is_none(), "gone at the next reap");
    let finals: Vec<StatusUpdate> = finals.into_iter().map(status_of).collect();
    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].tone, StatusTone::Warning);
    assert!(
        finals[0].message.starts_with("Force-stopped terminal"),
        "{}",
        finals[0].message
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
    assert!(finals.iter().all(|f| f.tone == StatusTone::Warning));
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
                label: "claude 2".to_string(),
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
    assert!(engine.closing_state("t2").is_some());

    end_the_wait(engine);
    let finals = reap_all(engine);

    assert_eq!(finals.len(), 1, "{finals:?}");
    assert_eq!(finals[0].key.as_deref(), Some("close-pty:t2"));
    assert_eq!(finals[0].tone, StatusTone::Warning);
    assert!(
        finals[0].message.starts_with("Closed the Claude 2 tab."),
        "{}",
        finals[0].message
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
