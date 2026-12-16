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
