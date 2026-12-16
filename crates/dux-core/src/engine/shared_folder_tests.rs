//! Several standalone agents in one folder.

use std::path::Path;

use crate::conversation::recognise::Recognition;
use crate::conversation::{CliIdentity, KnownCli, TabStart, Version};
use crate::engine::test_support::{sample_standalone_session, spawn_cat, test_engine};
use crate::engine::{Engine, ReconnectMode, ReconnectPlan, ResumeStart};
use crate::model::{AgentSession, ConversationStart, ProviderKind};

/// A standalone agent called `id` in `folder` running `provider`, recorded.
fn agent_in(engine: &mut Engine, id: &str, folder: &Path, provider: &str) -> AgentSession {
    let mut session = sample_standalone_session(id, &folder.to_string_lossy());
    session.provider = ProviderKind::new(provider);
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session.clone());
    session
}

fn launch(plan: anyhow::Result<ReconnectPlan>) -> Box<crate::worker::AgentLaunchRequest> {
    match plan.expect("a plan") {
        ReconnectPlan::Launch {
            request,
            detached_label,
            ..
        } => {
            assert_eq!(detached_label, None, "no other agent is stopped");
            request
        }
        other => panic!("expected a launch, got {other:?}"),
    }
}

fn status_of(request: &crate::worker::AgentLaunchRequest) -> String {
    match &request.kind {
        crate::worker::AgentLaunchKind::Reconnect { status_message } => {
            status_message.message().to_string()
        }
        other => panic!("expected a reconnect, got {other:?}"),
    }
}

#[test]
fn two_copilot_agents_in_one_folder_both_run_with_their_own_conversations() {
    let (mut engine, _tmp) = test_engine();
    let config = engine.config.providers.commands["copilot"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("tracked"),
        Recognition::Known(CliIdentity {
            cli: KnownCli::Copilot,
            version: Version::parse("1.0.127").expect("version"),
        }),
    );
    let folder = tempfile::tempdir().expect("folder");
    let first = agent_in(&mut engine, "first", folder.path(), "copilot");
    agent_in(&mut engine, "second", folder.path(), "copilot");

    let first_request = launch(engine.reconnect_plan("first", ReconnectMode::Normal, (24, 80)));
    assert!(engine.begin_tracked_launch(&first_request).is_none());
    engine
        .providers
        .insert(first.slot_tab_id().to_owned(), spawn_cat(folder.path()));

    assert!(
        engine.launch_conflict_scope("second").is_empty(),
        "starting the second agent ends nothing of the first"
    );
    let second_request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    assert!(engine.begin_tracked_launch(&second_request).is_none());

    assert!(
        engine.providers.contains_key(first.slot_tab_id()),
        "the first agent is still running"
    );
    let (TabStart::New(Some(first_id)), TabStart::New(Some(second_id))) =
        (&first_request.plan.start, &second_request.plan.start)
    else {
        panic!(
            "each starts its own conversation: {:?} and {:?}",
            first_request.plan.start, second_request.plan.start
        );
    };
    assert_ne!(first_id, second_id);
}

/// Two managed agents on one worktree still stop each other: the
/// one-at-a-time rule is the working copy's, not every folder's.
#[test]
fn a_start_stops_another_agent_only_on_a_managed_working_copy() {
    use crate::engine::test_support::sample_session;
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().to_string_lossy().to_string();
    let managed = |id: &str| {
        let mut session = sample_session(id, "p1", id);
        session
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = path.clone();
        session
    };
    let standalone = |id: &str| sample_standalone_session(id, &path);
    let elsewhere = sample_standalone_session("elsewhere", "/nowhere/else");

    assert!(Engine::start_would_stop(&managed("a"), &managed("b")));
    assert!(!Engine::start_would_stop(&managed("a"), &managed("a")));
    assert!(!Engine::start_would_stop(
        &standalone("a"),
        &standalone("b")
    ));
    assert!(!Engine::start_would_stop(&standalone("a"), &managed("b")));
    assert!(!Engine::start_would_stop(&managed("a"), &standalone("b")));
    assert!(!Engine::start_would_stop(&standalone("a"), &elsewhere));
}

/// "Continue" is kept per folder, so an untracked provider resumes only where
/// no other agent in the folder has run it, and the start says why.
#[test]
fn a_second_agent_on_an_untracked_command_starts_new_and_says_why() {
    let (mut engine, _tmp) = test_engine();
    engine.config.providers.commands.insert(
        "mycli".to_string(),
        crate::config::ProviderCommandConfig {
            command: "mycli".to_string(),
            resume_args: Some(vec!["--continue".to_string()]),
            ..Default::default()
        },
    );
    let folder = tempfile::tempdir().expect("folder");
    let other_folder = tempfile::tempdir().expect("other folder");
    let mut first = agent_in(&mut engine, "first", folder.path(), "mycli");
    let mut second = agent_in(&mut engine, "second", folder.path(), "mycli");
    for session in [&mut first, &mut second] {
        session.started_providers = vec!["mycli".to_string()];
    }
    engine.sessions = vec![first.clone(), second.clone()];

    let decide = |engine: &Engine, session: &AgentSession| {
        engine.tab_resume_decision(
            session,
            session.slot_tab_id(),
            &ProviderKind::new("mycli"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        )
    };
    assert_eq!(
        decide(&engine, &second),
        TabStart::AsToday(ConversationStart::Fresh)
    );
    let request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    assert!(!request.resume, "no resume_args for the second agent");
    let status = status_of(&request);
    assert!(status.contains("first-title"), "{status}");
    assert!(status.contains("same folder"), "{status}");

    // Alone in its folder, the same agent continues.
    first.workspace =
        sample_standalone_session("first", &other_folder.path().to_string_lossy()).workspace;
    engine.sessions = vec![first, second.clone()];
    assert_eq!(
        decide(&engine, &second),
        TabStart::AsToday(ConversationStart::Resume)
    );
}

/// An engine with an untracked provider `name` running `command`, continued
/// by `resume_args`.
fn untracked(engine: &mut Engine, name: &str, command: &str, resume_args: Option<&[&str]>) {
    engine.config.providers.commands.insert(
        name.to_string(),
        crate::config::ProviderCommandConfig {
            command: command.to_string(),
            resume_args: resume_args.map(|args| args.iter().map(|a| (*a).to_string()).collect()),
            track_conversations: Some(false),
            ..Default::default()
        },
    );
}

/// Two agents in one folder that have each run their provider: `first` on
/// `first_provider`, `second` on `second_provider`.
fn two_in_one_folder(
    engine: &mut Engine,
    folder: &Path,
    first_provider: &str,
    second_provider: &str,
) -> (AgentSession, AgentSession) {
    let mut first = agent_in(engine, "first", folder, first_provider);
    let mut second = agent_in(engine, "second", folder, second_provider);
    first.started_providers = vec![first_provider.to_string()];
    second.started_providers = vec![second_provider.to_string()];
    engine.sessions = vec![first.clone(), second.clone()];
    (first, second)
}

/// A provider that cannot continue at all starts new for its own reason, so
/// the start does not blame the other agent in the folder.
#[test]
fn a_provider_that_cannot_continue_does_not_blame_the_folder() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", None);
    let folder = tempfile::tempdir().expect("folder");
    two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");

    let request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    let status = status_of(&request);
    assert!(!status.contains("same folder"), "{status}");
}

/// A stopped extra tab started again says why it started new.
#[test]
fn a_stopped_tab_started_beside_a_folder_neighbour_says_why() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");
    engine.agent_tabs.insert(
        crate::ids::TabId::new("tab-2"),
        crate::engine::test_support::sample_tab("tab-2", "second", "mycli", 1),
    );

    let request = engine
        .dormant_tab_launch_request("tab-2", (24, 80))
        .expect("a launch");
    assert!(!request.resume);
    let crate::worker::AgentLaunchKind::Tab { status_message, .. } = &request.kind else {
        panic!("a tab launch, got {:?}", request.kind);
    };
    let status = status_message.message().to_string();
    assert!(status.contains("first-title"), "{status}");
    assert!(status.contains("same folder"), "{status}");
}

/// The browser's start of a stopped first tab says why it started new.
#[test]
fn the_reconnect_message_names_the_folder_neighbour() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    let (_, second) = two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");

    let status = engine
        .agent_reconnect_status_message(&second, ConversationStart::Fresh)
        .message()
        .to_string();
    assert!(status.contains("first-title"), "{status}");
    assert!(status.contains("same folder"), "{status}");
}

/// The reopen at startup, silent when it continues, says why it started new.
#[test]
fn the_reopen_at_startup_says_why_it_started_new() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    let (_, second) = two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");

    let request = engine.build_agent_launch_request(
        second,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    assert!(!request.resume);
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Ok(crate::worker::WorkerEvent::PollerStatus(status)) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(50))
        {
            let said = status.message;
            if said.contains("same folder") {
                assert!(said.contains("first-title"), "{said}");
                assert!(said.contains("second-title"), "{said}");
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the reopen never said why it started new"
        );
    }
}

/// Two provider names that run one command share its "continue".
#[test]
fn two_providers_on_one_command_share_its_continue() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    untracked(&mut engine, "mycli-work", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli-work");

    let request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    assert!(!request.resume, "no resume_args for the second agent");
    let status = status_of(&request);
    assert!(status.contains("first-title"), "{status}");
}

/// Two provider names whose commands run one known CLI share its "continue".
#[test]
fn two_providers_on_one_cli_share_its_continue() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "claude-home", "claude", Some(&["--continue"]));
    untracked(
        &mut engine,
        "claude-work",
        "/opt/work/bin/claude",
        Some(&["--continue"]),
    );
    let folder = tempfile::tempdir().expect("folder");
    two_in_one_folder(&mut engine, folder.path(), "claude-home", "claude-work");

    let request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    assert!(!request.resume, "no resume_args for the second agent");
}

/// A stopped tab's card says it starts new, and why, where the folder
/// neighbour is the reason; alone in its folder it says nothing of the kind.
#[test]
fn a_stopped_tab_beside_a_folder_neighbour_says_on_its_card_that_it_starts_new() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    let other_folder = tempfile::tempdir().expect("other folder");
    let (mut first, second) = two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");

    let card_note = |engine: &Engine| {
        engine
            .session_view("second")
            .expect("a view")
            .tabs
            .into_iter()
            .find(|tab| tab.id == second.slot_tab_id().as_str())
            .expect("the first tab")
            .start_note
            .map(|note| note.plain())
    };
    let note = card_note(&engine).expect("a note");
    assert!(note.contains("starts a new conversation"), "{note}");
    assert!(note.contains("first-title"), "{note}");

    first.workspace =
        sample_standalone_session("first", &other_folder.path().to_string_lossy()).workspace;
    engine.sessions = vec![first, second.clone()];
    assert_eq!(card_note(&engine), None);
}

/// Answer the folder probe of each agent in `ids`, as the drain does.
fn probe_folders(engine: &mut Engine, ids: &[&str]) {
    for id in ids {
        engine.spawn_folder_repo_probe(id);
    }
    let mut answered = 0;
    while answered < ids.len() {
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the probe answers");
        if matches!(
            event,
            crate::worker::WorkerEvent::FolderRepoStatusReady { .. }
        ) {
            answered += 1;
        }
        let _ = engine.process_worker_event(event);
    }
}

/// The question whether another agent shares the folder reads nothing from
/// disk: a link is known as the folder it names once a worker has looked, and
/// until then the folders are compared as written.
#[test]
fn a_link_to_the_folder_is_one_folder_once_a_worker_has_looked() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("real");
    std::fs::create_dir(&folder).expect("folder");
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&folder, &link).expect("link");
    let mut first = agent_in(&mut engine, "first", &folder, "mycli");
    let mut second = agent_in(&mut engine, "second", &link, "mycli");
    first.started_providers = vec!["mycli".to_string()];
    second.started_providers = vec!["mycli".to_string()];
    engine.sessions = vec![first, second.clone()];
    let decide = |engine: &Engine| {
        engine.tab_resume_decision(
            &second,
            second.slot_tab_id(),
            &ProviderKind::new("mycli"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        )
    };

    assert_eq!(
        decide(&engine),
        TabStart::AsToday(ConversationStart::Resume),
        "no worker has looked yet, so the folders are compared as written"
    );
    probe_folders(&mut engine, &["first", "second"]);
    assert_eq!(
        decide(&engine),
        TabStart::AsToday(ConversationStart::Fresh),
        "the link is the same folder"
    );
}

/// Several agents reopened at startup beside a folder neighbour each keep
/// their sentence until a surface shows it, and none replaces another.
#[test]
fn every_reopen_at_startup_keeps_its_sentence_until_a_surface_shows_it() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    let (_, second) = two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");
    let mut third = agent_in(&mut engine, "third", folder.path(), "mycli");
    third.started_providers = vec!["mycli".to_string()];
    engine.sessions.retain(|session| session.id != "third");
    engine.sessions.push(third.clone());

    for session in [second, third] {
        let request = engine.build_agent_launch_request(
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatched");
    }
    let waiting: Vec<String> = engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .filter(|message| message.contains("same folder"))
        .collect();
    for agent in ["second-title", "third-title"] {
        assert!(
            waiting
                .iter()
                .any(|message| message.contains(&format!("Reopened agent \"{agent}\""))),
            "{agent} is still to be said: {waiting:?}"
        );
    }
}

/// A tab's start that waited to learn its provider's CLI, and then went new
/// because of another agent in the folder, says that agent is why.
#[test]
fn a_start_decided_again_after_waiting_names_the_folder_neighbour() {
    let (mut engine, _tmp) = test_engine();
    engine.config.providers.commands.insert(
        "mine".to_string(),
        crate::config::ProviderCommandConfig {
            command: "copilot".to_string(),
            resume_args: Some(vec!["--continue".to_string()]),
            ..Default::default()
        },
    );
    let folder = tempfile::tempdir().expect("folder");
    two_in_one_folder(&mut engine, folder.path(), "mine", "mine");
    let tab = crate::engine::test_support::sample_tab("t2", "second", "mine", 1);
    engine.agent_tabs.insert(crate::ids::TabId::new("t2"), tab);

    let request = engine
        .dormant_tab_launch_request("t2", (24, 80))
        .expect("a launch");
    assert!(request.plan.awaiting_cli.is_some(), "the decision waits");
    let config = engine.config.providers.commands["mine"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("a key"),
        Recognition::Unanswered,
    );

    let super::conversations::Prepared::Go(request) =
        engine.prepare_conversation(Box::new(request))
    else {
        panic!("the launch goes ahead");
    };
    assert!(!request.resume, "it starts new");
    let crate::worker::AgentLaunchKind::Tab { status_message, .. } = &request.kind else {
        panic!("expected a tab's launch, got {:?}", request.kind);
    };
    let status = status_message.message();
    assert!(
        status.contains("same folder") && status.contains("first-title"),
        "{status}"
    );
}
