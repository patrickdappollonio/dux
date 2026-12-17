//! Several standalone agents in one folder.

use std::path::Path;

use crate::conversation::recognise::Recognition;
use crate::conversation::{CliIdentity, TabStart, Version};
use crate::engine::test_support::{sample_standalone_session, spawn_cat, test_engine};
use crate::engine::{Engine, ReconnectMode, ReconnectPlan, ResumeStart};
use crate::known_cli::KnownCli;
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
    probe_folders(&mut engine, &["first", "second"]);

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

/// The reopen at startup, silent when it continues, says why it started new.
#[test]
fn the_reopen_at_startup_says_why_it_started_new() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let folder = tempfile::tempdir().expect("folder");
    let (_, second) = two_in_one_folder(&mut engine, folder.path(), "mycli", "mycli");
    probe_folders(&mut engine, &["first", "second"]);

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

/// Two agents in one folder that have each run `claude`, a provider dux tracks
/// as Claude, the second with a conversation its first tab reopens.
fn two_on_tracked_claude(engine: &mut Engine, folder: &Path) -> AgentSession {
    let claude = engine
        .config
        .providers
        .commands
        .get_mut("claude")
        .expect("a claude provider");
    claude.args = Vec::new();
    claude.cli = Some("claude".to_string());
    engine.know_provider_cli_for_tests("claude", KnownCli::Claude, "2.1.348");
    let (_, second) = two_in_one_folder(engine, folder, "claude", "claude");
    engine.record_tab_conversation_for_tests(
        second.slot_tab_id().as_str(),
        "claude",
        "bb9c6591-ae2f-450d-9004-873c512a900a",
    );
    second
}

/// Run `request`, begun as its dispatch begins it, untracked after all, as its
/// worker does when it cannot use dux's plugin folder.
fn ready_untracked(engine: &mut Engine, request: &mut crate::worker::AgentLaunchRequest) {
    assert!(
        matches!(request.plan.start, TabStart::Reopen(_)),
        "{:?}",
        request.plan.start
    );
    assert!(engine.begin_tracked_launch(request).is_none());
    request.run_untracked();
    engine.tracked_launch_ready(request);
}

/// A Claude reopen that runs untracked after all beside a folder neighbour
/// says, out loud, that it started new and why, as an untracked start does.
#[test]
fn a_reopen_that_runs_untracked_after_all_beside_a_folder_neighbour_says_why_it_started_new() {
    let (mut engine, _tmp) = test_engine();
    let folder = tempfile::tempdir().expect("folder");
    two_on_tracked_claude(&mut engine, folder.path());

    let mut request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    ready_untracked(&mut engine, &mut request);
    assert_eq!(
        request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh)
    );
    let status = status_of(&request);
    assert!(status.starts_with("Started fresh"), "{status}");
    assert!(status.contains("first-title"), "{status}");
    assert!(status.contains("same folder"), "{status}");
    assert_eq!(request.status_quiet, crate::statusline::QuietSurfaces::LOUD);
}

/// The same reopen at startup says why it started new, as an untracked
/// provider's reopen at startup does.
#[test]
fn the_reopen_at_startup_that_runs_untracked_after_all_says_why_it_started_new() {
    let (mut engine, _tmp) = test_engine();
    let folder = tempfile::tempdir().expect("folder");
    let second = two_on_tracked_claude(&mut engine, folder.path());

    let mut request = engine.build_agent_launch_request(
        second,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    ready_untracked(&mut engine, &mut request);
    let said: Vec<String> = engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .filter(|said| said.contains("same folder"))
        .collect();
    let [said] = said.as_slice() else {
        panic!("one sentence says why: {said:?}");
    };
    assert!(said.starts_with("Reopened agent"), "{said}");
    assert!(said.contains("first-title"), "{said}");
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

/// A folder and a link to it, under `root`.
fn folder_and_link(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let folder = root.join("real");
    std::fs::create_dir(&folder).expect("folder");
    let link = root.join("link");
    std::os::unix::fs::symlink(&folder, &link).expect("link");
    (folder, link)
}

/// Process worker events until `count` folder probes have answered.
fn until_probes_answer(engine: &mut Engine, count: usize) {
    let mut answered = 0;
    while answered < count {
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

/// The sentences still to be said that tell of a start beside a folder
/// neighbour.
fn neighbour_sentences(engine: &Engine) -> Vec<String> {
    engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .filter(|message| message.contains("same folder"))
        .collect()
}

/// Right after dux opens, before any probe has answered, a reopen of an agent
/// whose folder another agent reaches through a link waits for the probes, and
/// then starts new and says why: the question reads nothing from disk itself.
#[test]
fn a_reopen_beside_a_link_to_its_folder_waits_for_the_probe_and_starts_new() {
    let (mut engine, _tmp) = test_engine();
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    let mut first = agent_in(&mut engine, "first", &folder, "mycli");
    let mut second = agent_in(&mut engine, "second", &link, "mycli");
    first.started_providers = vec!["mycli".to_string()];
    second.started_providers = vec!["mycli".to_string()];
    engine.sessions = vec![first, second.clone()];

    let request = engine.build_agent_launch_request(
        second,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    assert!(
        request.plan.awaiting.is_some(),
        "the decision waits for the folders"
    );
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    assert!(
        neighbour_sentences(&engine).is_empty(),
        "nothing decided yet"
    );

    until_probes_answer(&mut engine, 2);
    let said = neighbour_sentences(&engine);
    assert!(
        said.iter().any(|message| message.contains("first-title")),
        "the reopen started new beside the agent in the linked folder: {said:?}"
    );
}

/// Continuing once is blocked by a conversation of an agent that reaches the
/// folder through a link, also before any probe of this run has answered.
#[test]
fn continuing_once_beside_a_link_waits_for_the_probe_and_is_blocked() {
    use crate::conversation::BlockReason;
    use crate::storage::TabConversation;
    let (mut engine, _tmp) = test_engine();
    let config = engine.config.providers.commands["copilot"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("tracked"),
        Recognition::Known(CliIdentity {
            cli: KnownCli::Copilot,
            version: Version::parse("1.0.127").expect("version"),
        }),
    );
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    let first = agent_in(&mut engine, "first", &folder, "copilot");
    let second = agent_in(&mut engine, "second", &link, "copilot");
    for (tab, id, continue_once) in [
        (first.slot_tab_id().as_str(), Some("theirs"), false),
        (second.slot_tab_id().as_str(), None, true),
    ] {
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: tab.into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: id.map(str::to_string),
                used: id.is_some(),
                continue_once,
            })
            .expect("seed");
    }
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(true);
    let plan = |engine: &Engine| {
        engine.launch_plan(
            &second,
            second.slot_tab_id(),
            &ProviderKind::new("copilot"),
            ConversationStart::Resume,
            ResumeStart::Eligible,
        )
    };

    let waiting = plan(&engine);
    probe_folders(&mut engine, &["first", "second"]);
    let decided = plan(&engine);
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(false);
    assert!(
        waiting.awaiting.is_some(),
        "the decision waits for the folders"
    );
    let TabStart::Blocked(blocked) = decided.start else {
        panic!("continuing would pick the other agent's conversation: {decided:?}");
    };
    assert_eq!(blocked.reason, BlockReason::FolderHasAnother);
    assert_eq!(blocked.session_id, "first");
}

/// What a probe found is kept for the next start of dux, which knows a link
/// is the folder before any probe of its own has answered.
#[test]
fn the_next_start_of_dux_knows_a_link_is_the_folder_before_any_probe() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    {
        let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
        agent_in(&mut engine, "first", &folder, "mycli");
        agent_in(&mut engine, "second", &link, "mycli");
        probe_folders(&mut engine, &["first", "second"]);
    }
    crate::folder_wait::forget_learned_under(root.path());
    let _engine = crate::engine::test_support::test_engine_at(tmp.path());
    assert!(crate::engine::real_folders::same_known_folder(
        &folder.to_string_lossy(),
        &link.to_string_lossy()
    ));
}

/// A link that now leads elsewhere, or a folder that is gone, leaves no old
/// answer in use, in this run or the next.
#[test]
fn a_link_that_moves_or_a_folder_that_goes_leaves_no_old_answer() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).expect("elsewhere");
    let (folder, link) = (
        folder.to_string_lossy().to_string(),
        link.to_string_lossy().to_string(),
    );
    let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
    agent_in(&mut engine, "first", Path::new(&folder), "mycli");
    agent_in(&mut engine, "second", Path::new(&link), "mycli");
    probe_folders(&mut engine, &["first", "second"]);
    assert!(crate::engine::real_folders::same_known_folder(
        &folder, &link
    ));

    std::fs::remove_file(&link).expect("unlink");
    std::os::unix::fs::symlink(&elsewhere, &link).expect("relink");
    probe_folders(&mut engine, &["second"]);
    assert!(
        !crate::engine::real_folders::same_known_folder(&folder, &link),
        "the link leads elsewhere now"
    );

    std::fs::remove_file(&link).expect("unlink");
    probe_folders(&mut engine, &["second"]);
    assert!(
        !crate::engine::real_folders::same_known_folder(&link, &elsewhere.to_string_lossy()),
        "a link that is gone leads nowhere"
    );
    drop(engine);
    crate::folder_wait::forget_learned_under(root.path());
    let _engine = crate::engine::test_support::test_engine_at(tmp.path());
    assert!(
        !crate::engine::real_folders::same_known_folder(&link, &elsewhere.to_string_lossy()),
        "nor in the next run"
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
    probe_folders(&mut engine, &["first", "second", "third"]);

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

/// The one-time messages kept for the next start of dux, as it reads them.
fn restored_messages(root: &Path) -> Vec<String> {
    let mut engine = crate::engine::test_support::test_engine_at(root);
    engine.sessions = engine.session_store.load_sessions().expect("agents");
    engine.conversations = crate::engine::ConversationRuntime::restored(&engine.session_store);
    engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .collect()
}

/// The sentence that an agent was reopened new goes with the agent, off the
/// line that shows it too, while the messages about tracking stay for the
/// next start of dux.
#[test]
fn a_reopened_new_sentence_goes_with_its_agent_and_the_tracking_ones_stay() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let folder = tempfile::tempdir().expect("folder");
    let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
    let agent = agent_in(&mut engine, "first", folder.path(), "mycli");
    let name = format!("reopened_new:{}", agent.slot_tab_id());
    engine.say_once_for_tests(&name, "Reopened agent first new.".into());
    engine.say_once_for_tests(
        "earlier_conversations:first:mycli",
        "Agent first starts a new mycli conversation.".into(),
    );
    engine.say_once_for_tests(
        "tracking_off_by_arg:mycli",
        "Tabs of mycli start as any.".into(),
    );
    while engine.worker_rx.try_recv().is_ok() {}

    engine.finish_delete_session("first").expect("deleted");
    let said: Vec<String> = engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .collect();
    assert_eq!(said, vec!["Tabs of mycli start as any.".to_string()]);
    let withdrawn = std::iter::from_fn(|| engine.worker_rx.try_recv().ok()).any(|event| {
        matches!(
            event,
            crate::worker::WorkerEvent::PollerStatusWithdrawn(key)
                if key == format!("{}{name}", crate::engine::ONCE_NOTICE_KEY_PREFIX)
        )
    });
    assert!(withdrawn, "the line that shows it lets it go");
    drop(engine);

    assert_eq!(
        restored_messages(tmp.path()),
        vec!["Tabs of mycli start as any.".to_string()]
    );
}

/// A sentence kept from an earlier run about a tab that is gone since is
/// never shown.
#[test]
fn a_kept_reopened_new_sentence_about_a_gone_tab_is_never_shown() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let folder = tempfile::tempdir().expect("folder");
    {
        let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
        let agent = agent_in(&mut engine, "first", folder.path(), "mycli");
        engine.say_once_for_tests(
            &format!("reopened_new:{}", agent.slot_tab_id()),
            "Reopened agent first new.".into(),
        );
        engine.session_store.delete_session("first").expect("gone");
    }
    assert_eq!(restored_messages(tmp.path()), Vec::<String>::new());
}

/// `first` in a folder and `second` in a link to it, both having run the
/// untracked `mycli`, with no look of this run at either folder yet.
fn link_pair(engine: &mut Engine, root: &Path) -> (AgentSession, AgentSession) {
    untracked(engine, "mycli", "mycli", Some(&["--continue"]));
    let (folder, link) = folder_and_link(root);
    let mut first = agent_in(engine, "first", &folder, "mycli");
    let mut second = agent_in(engine, "second", &link, "mycli");
    first.started_providers = vec!["mycli".to_string()];
    second.started_providers = vec!["mycli".to_string()];
    engine.sessions = vec![first.clone(), second.clone()];
    (first, second)
}

/// The agents whose folders a resuming start of `session`'s first tab on
/// `provider` waits for, sorted.
fn waits_for(engine: &Engine, session: &AgentSession, provider: &str) -> Vec<String> {
    let mut ids = engine.folders_a_start_waits_for(
        session,
        session.slot_tab_id(),
        &ProviderKind::new(provider),
        ConversationStart::Resume,
        ResumeStart::Eligible,
    );
    ids.sort();
    ids
}

/// Dispatch the startup reopen of `session`, which parks while its decision waits.
fn reopen_parked(engine: &mut Engine, session: AgentSession) {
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
    assert_eq!(engine.parked_launches().len(), 1, "the reopen waits");
}

/// Process every worker event that arrives within `quiet` of the last one.
fn drain(engine: &mut Engine, quiet: std::time::Duration) {
    while let Ok(event) = engine.worker_rx.recv_timeout(quiet) {
        let _ = engine.process_worker_event(event);
    }
}

/// The sentences still to be said that a folder did not answer.
fn unanswered_sentences(engine: &Engine) -> Vec<String> {
    engine
        .unsaid_notices()
        .into_iter()
        .map(|status| status.message)
        .filter(|message| message.contains("so the start that waited for it went ahead"))
        .collect()
}

/// A start waits only for the folders its decision reads: its own and those of
/// the agents that ran a provider sharing its "continue", never an unrelated
/// agent's, never a start that continues nothing, and never a managed agent's.
#[test]
fn a_start_waits_only_for_the_folders_its_decision_reads() {
    use crate::engine::test_support::sample_session;
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let (_, second) = link_pair(&mut engine, root.path());
    untracked(&mut engine, "other", "othercli", Some(&["--continue"]));
    let mut stranger = agent_in(&mut engine, "stranger", elsewhere.path(), "other");
    stranger.started_providers = vec!["other".to_string()];
    engine.sessions.retain(|session| session.id != "stranger");
    engine.sessions.push(stranger);
    let mut managed = sample_session("managed", "p1", "feat");
    managed.provider = ProviderKind::new("other");
    managed.started_providers = vec!["other".to_string()];
    engine.sessions.push(managed.clone());

    assert_eq!(waits_for(&engine, &second, "mycli"), ["first", "second"]);
    assert!(
        waits_for(&engine, &managed, "other").is_empty(),
        "beside the stranger, which ran the same provider"
    );
    assert!(
        engine
            .folders_a_start_waits_for(
                &second,
                second.slot_tab_id(),
                &ProviderKind::new("mycli"),
                ConversationStart::Fresh,
                ResumeStart::Eligible,
            )
            .is_empty(),
        "a fresh start reads no folder"
    );

    probe_folders(&mut engine, &["first", "second"]);
    assert!(
        waits_for(&engine, &second, "mycli").is_empty(),
        "the stranger's folder, never looked at, holds nothing back"
    );
}

/// A continue whose database cannot be read waits for every folder that may
/// hold another agent's conversation.
#[test]
fn continuing_once_with_a_database_that_cannot_be_read_waits_for_every_folder() {
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(true);
    let (mut engine, _tmp) = test_engine();
    let config = engine.config.providers.commands["copilot"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("tracked"),
        Recognition::Known(CliIdentity {
            cli: KnownCli::Copilot,
            version: Version::parse("1.0.127").expect("version"),
        }),
    );
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    let first = agent_in(&mut engine, "first", &folder, "copilot");
    agent_in(&mut engine, "second", &link, "copilot");
    rusqlite::Connection::open(&engine.paths.sessions_db_path)
        .expect("open")
        .execute("drop table tab_conversations", [])
        .expect("drop");
    let mut waits = engine.folders_a_start_waits_for(
        &first,
        first.slot_tab_id(),
        &ProviderKind::new("copilot"),
        ConversationStart::Resume,
        ResumeStart::Required,
    );
    crate::conversation::test_hooks::COPILOT_CONTINUES.set(false);
    waits.sort();
    assert_eq!(waits, ["first", "second"]);
}

/// A managed agent that ran the same command neither holds back a standalone
/// agent's start nor is named as a folder that did not answer.
#[test]
fn a_managed_agent_on_the_same_command_holds_back_no_standalone_start() {
    use crate::engine::test_support::sample_session;
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    let (_, second) = link_pair(&mut engine, root.path());
    let worktree = root.path().join("worktree");
    std::fs::create_dir(&worktree).expect("worktree");
    let mut managed = sample_session("managed", "p1", "feat");
    managed.provider = ProviderKind::new("mycli");
    managed.started_providers = vec!["mycli".to_string()];
    managed
        .workspace
        .as_managed_mut()
        .expect("managed")
        .worktree_path = worktree.to_string_lossy().to_string();
    engine.sessions.push(managed);

    assert_eq!(waits_for(&engine, &second, "mycli"), ["first", "second"]);
    reopen_parked(&mut engine, second);
    until_probes_answer(&mut engine, 2);
    drain(&mut engine, std::time::Duration::from_millis(300));
    assert!(engine.parked_launches().is_empty(), "the start went ahead");
    engine
        .real_folders
        .age_waits_for_tests(super::real_folders::FOLDER_LOOK_WAIT);
    engine.poll_folder_look_waits();
    assert_eq!(unanswered_sentences(&engine), Vec::<String>::new());
}

/// A tab that opens its own recorded conversation by id reads no folder, so
/// its start never waits for one.
#[test]
fn a_tab_that_opens_its_own_conversation_by_id_does_not_wait() {
    use crate::storage::TabConversation;
    let (mut engine, _tmp) = test_engine();
    let config = engine.config.providers.commands["copilot"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("tracked"),
        Recognition::Known(CliIdentity {
            cli: KnownCli::Copilot,
            version: Version::parse("1.0.127").expect("version"),
        }),
    );
    let root = tempfile::tempdir().expect("root");
    let (folder, link) = folder_and_link(root.path());
    let first = agent_in(&mut engine, "first", &folder, "copilot");
    let second = agent_in(&mut engine, "second", &link, "copilot");
    for (tab, id) in [
        (first.slot_tab_id().as_str(), "theirs"),
        (second.slot_tab_id().as_str(), "mine"),
    ] {
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: tab.into(),
                provider: "copilot".into(),
                cli: "copilot".into(),
                conversation_id: Some(id.into()),
                used: true,
                continue_once: false,
            })
            .expect("seed");
    }

    let plan = engine.launch_plan(
        &second,
        second.slot_tab_id(),
        &ProviderKind::new("copilot"),
        ConversationStart::Resume,
        ResumeStart::Eligible,
    );
    assert!(plan.awaiting.is_none(), "nothing to wait for: {plan:?}");
}

/// A folder whose look never answers holds a start only until the wait is
/// over: then it goes ahead with what dux kept of the folder. The person is
/// told once which folder did not answer when it has been silent ten seconds,
/// and the clock is moved, not slept on.
#[test]
fn a_folder_that_never_answers_lets_the_start_go_with_the_kept_answer_and_is_named_once() {
    let tmp = crate::test_scratch::ScratchDir::new();
    let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
    let root = tempfile::tempdir().expect("root");
    let (first, second) = link_pair(&mut engine, root.path());
    // An earlier run learned that the link leads to the folder, which it
    // keeps resolved.
    let real = std::fs::canonicalize(first.directory()).expect("the folder");
    engine
        .session_store
        .set_app_state(
            &format!("real_folder:{}", second.directory()),
            &real.to_string_lossy(),
        )
        .expect("kept");
    engine.real_folders = crate::engine::RealFolders::restored(&engine.session_store);
    // The look at the link hangs, as on a dead network drive.
    engine.mark_in_flight(crate::engine::InFlightKey::FolderRepoProbe(
        "second".to_string(),
    ));

    reopen_parked(&mut engine, second);
    drain(&mut engine, std::time::Duration::from_millis(300));
    engine.poll_folder_look_waits();
    drain(&mut engine, std::time::Duration::from_millis(100));
    assert_eq!(
        engine.parked_launches().len(),
        1,
        "the wait is not over yet"
    );

    engine
        .real_folders
        .age_waits_for_tests(super::real_folders::FOLDER_LOOK_WAIT);
    engine.poll_folder_look_waits();
    engine.poll_folder_look_waits();
    drain(&mut engine, std::time::Duration::from_millis(300));
    assert!(engine.parked_launches().is_empty(), "the start went ahead");
    assert_eq!(
        unanswered_sentences(&engine),
        Vec::<String>::new(),
        "a cold disk is no dead drive"
    );
    let link = root.path().join("link");
    let dead = crate::folder_wait::silence(&link);
    let _waiting = crate::folder_wait::look(&link);
    dead.pass_the_wait();
    engine.poll_folder_look_waits();
    engine.poll_folder_look_waits();
    drop(dead);
    let said = unanswered_sentences(&engine);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&format!("{}", link.display())));
    assert!(
        said[0].contains("did not answer within 10 seconds"),
        "the folder went silent: {}",
        said[0]
    );
    assert!(
        neighbour_sentences(&engine)
            .iter()
            .any(|message| message.contains("first-title")),
        "the kept answer made the link the folder, so it started new"
    );
}

/// A look at a folder that cannot start holds no start back, and says so.
#[test]
fn a_look_that_cannot_start_lets_the_start_go_at_once() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    let (_, second) = link_pair(&mut engine, root.path());
    engine
        .force_loop_worker_spawn_failure
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let request = engine.build_agent_launch_request(
        second,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    drain(&mut engine, std::time::Duration::from_millis(300));
    assert!(engine.parked_launches().is_empty(), "nothing holds it");
    let said = unanswered_sentences(&engine);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("dux could not start looking where the folder"),
        "dux could not look: {}",
        said[0]
    );
}

/// The probe says where a folder leads before it asks git about it.
#[test]
fn the_probe_says_where_a_folder_leads_before_git_answers() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    link_pair(&mut engine, root.path());
    engine.spawn_folder_repo_probe("second");
    let first = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("an answer");
    assert!(
        matches!(first, crate::worker::WorkerEvent::RealFolderFound { .. }),
        "{first:?}"
    );
}

/// A reconnect worded as a resume before it waited is worded by the start it
/// made once the folders answered.
#[test]
fn a_reconnect_that_waited_is_worded_by_the_start_it_made() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    link_pair(&mut engine, root.path());
    let request = launch(engine.reconnect_plan("second", ReconnectMode::Normal, (24, 80)));
    assert!(request.plan.awaiting.is_some(), "it waits");
    assert!(
        !status_of(&request).contains("first-title"),
        "worded before the folders answered"
    );

    probe_folders(&mut engine, &["first", "second"]);
    let super::conversations::Prepared::Go(request) = engine.prepare_conversation(request) else {
        panic!("decided now");
    };
    let status = status_of(&request);
    assert!(!request.resume);
    assert!(status.starts_with("Started fresh"), "{status}");
    assert!(status.contains("first-title"), "{status}");
    assert_eq!(request.status_quiet, crate::statusline::QuietSurfaces::LOUD);
}

/// Stopping a tab, or its agent, whose start still waits cancels the start:
/// it never launches, and the stop says it stopped something.
#[test]
fn stopping_a_waiting_start_cancels_it() {
    for stop in ["tab", "agent", "agent at once"] {
        let (mut engine, _tmp) = test_engine();
        let root = tempfile::tempdir().expect("root");
        let (_, second) = link_pair(&mut engine, root.path());
        let tab = second.slot_tab_id().to_owned();
        reopen_parked(&mut engine, second);

        match stop {
            "tab" => assert!(engine.kill_tab_runtime(tab.as_str()).killed),
            "agent" => assert!(matches!(
                engine.begin_detach_session("second"),
                crate::engine::DetachSessionOutcome::StoppedBeforeStart { .. }
            )),
            _ => assert!(matches!(
                engine.force_detach_session("second"),
                crate::engine::ForceDetachOutcome::Stopped { stopped: 1, .. }
            )),
        }
        assert!(engine.parked_launches().is_empty(), "{stop}");
        assert!(!engine.tab_is_live(&tab), "{stop}");

        drain(&mut engine, std::time::Duration::from_millis(300));
        assert!(!engine.tab_is_live(&tab), "{stop}: it never launched");
        assert!(neighbour_sentences(&engine).is_empty(), "{stop}");
    }
}

/// Why a start in [`parked_start`] waits.
#[derive(Clone, Copy, Debug)]
enum WaitReason {
    /// A folder beside it has not answered yet.
    Folder,
    /// dux has not learned which CLI its provider runs.
    Cli,
}

/// An agent `second` with an extra tab `t2`, whose start of `kind` on `tab`
/// waits for `reason`, with a client following the start as `op-<tab>`.
fn parked_start(
    engine: &mut Engine,
    root: &Path,
    reason: WaitReason,
    tab: &str,
    kind: crate::worker::AgentLaunchKind,
) {
    let provider = match reason {
        WaitReason::Folder => {
            link_pair(engine, root);
            "mycli"
        }
        WaitReason::Cli => {
            // Named like Copilot and not asked about yet; the look that would
            // ask is held, so nothing runs a real CLI.
            engine
                .config
                .providers
                .commands
                .get_mut("copilot")
                .expect("copilot")
                .command = "copilot".to_string();
            engine.mark_in_flight(crate::engine::InFlightKey::ProviderCommandCheck);
            let mut second = agent_in(engine, "second", root, "copilot");
            second.started_providers = vec!["copilot".to_string()];
            engine.sessions = vec![second];
            "copilot"
        }
    };
    let tab_row = crate::engine::test_support::sample_tab("t2", "second", provider, 1);
    engine
        .session_store
        .insert_agent_tab(&tab_row)
        .expect("the tab");
    engine
        .agent_tabs
        .insert(crate::ids::TabId::new("t2"), tab_row);
    let session = engine.session_by_id("second").cloned().expect("agent");
    let request = engine.build_tab_launch_request(
        crate::ids::TabId::new(tab),
        (tab == "t2").then(|| ProviderKind::new(provider)),
        session,
        ConversationStart::Resume,
        (24, 80),
        kind,
    );
    follow(engine, tab);
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    assert!(
        engine
            .parked_launches()
            .iter()
            .any(|parked| parked.tab_id.as_str() == tab),
        "{reason:?}: the start of {tab} waits"
    );
}

/// A client following the start of `tab`, as `op-<tab>`.
fn follow(engine: &Engine, tab: &str) {
    let id = format!("op-{tab}");
    engine.operations.open(
        &id,
        crate::operations::OperationKind::TabStart,
        crate::operations::OperationPolicy {
            unknown_after: std::time::Duration::from_secs(60),
            retention: std::time::Duration::from_secs(60),
        },
        std::time::Instant::now(),
    );
    engine
        .operations
        .await_key(&id, &crate::operations::launch_binding_key(tab));
}

/// What the client following the start of `tab` was last told.
fn followed(engine: &Engine, tab: &str) -> crate::operations::OperationState {
    engine
        .operations
        .view(&format!("op-{tab}"), std::time::Instant::now())
        .expect("followed")
        .state
}

/// A browser's busy for the reconnect of `session_id`, as the web keeps it.
fn web_reconnect_busy(engine: &mut Engine, session_id: &str) -> String {
    let op = crate::engine::status_op("Reconnecting\u{2026}").resolve_in_handler(
        |o: &crate::engine::LaunchOutcome| crate::engine::launch_outcome_final(o),
    );
    let id = op.id().to_string();
    engine
        .pending_web_launch_ops
        .insert(session_id.to_string(), op);
    id
}

/// Whether the busy `id` a browser shows was taken back.
fn withdrawn(engine: &Engine, id: &str) -> bool {
    std::iter::from_fn(|| engine.worker_rx.try_recv().ok()).any(|event| {
        matches!(event, crate::worker::WorkerEvent::PollerStatusWithdrawn(ref key) if key == id)
    })
}

fn tab_kind() -> crate::worker::AgentLaunchKind {
    crate::worker::AgentLaunchKind::Tab {
        is_fresh: false,
        status_message: "Started the tab.".into(),
    }
}

/// Closing a tab whose start waits, for either reason, ends the start: it
/// never launches, and the client that followed it learns it ended.
#[test]
fn closing_a_tab_whose_start_waits_ends_the_start_and_tells_who_followed_it() {
    for reason in [WaitReason::Folder, WaitReason::Cli] {
        let (mut engine, _tmp) = test_engine();
        let root = tempfile::tempdir().expect("root");
        parked_start(&mut engine, root.path(), reason, "t2", tab_kind());

        engine.close_tab("second", "t2").expect("closed");
        assert!(engine.parked_launches().is_empty(), "{reason:?}");
        assert_eq!(
            followed(&engine, "t2"),
            crate::operations::OperationState::Failed,
            "{reason:?}"
        );
        drain(&mut engine, std::time::Duration::from_millis(300));
        assert!(
            !engine.tab_is_live(crate::ids::TabIdRef::new("t2")),
            "{reason:?}: it never launched"
        );
    }
}

/// Deleting an agent whose start waits, of any kind and for either reason,
/// ends the start, and a browser or client that followed it learns it ended.
#[test]
fn deleting_an_agent_whose_start_waits_ends_the_start_and_tells_who_followed_it() {
    type Kind = fn() -> crate::worker::AgentLaunchKind;
    let kinds: [(&str, Kind); 3] = [
        ("second-slot", || {
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: "Resumed.".into(),
            }
        }),
        ("second-slot", || {
            crate::worker::AgentLaunchKind::StartupAutoReopen
        }),
        ("t2", tab_kind),
    ];
    for reason in [WaitReason::Folder, WaitReason::Cli] {
        for (tab, kind) in kinds {
            let (mut engine, _tmp) = test_engine();
            let root = tempfile::tempdir().expect("root");
            parked_start(&mut engine, root.path(), reason, tab, kind());
            let busy = web_reconnect_busy(&mut engine, "second");
            let reconnect = matches!(kind(), crate::worker::AgentLaunchKind::Reconnect { .. });

            engine.finish_delete_session("second").expect("deleted");
            assert!(engine.parked_launches().is_empty(), "{reason:?} {tab}");
            assert_eq!(
                followed(&engine, tab),
                crate::operations::OperationState::Failed,
                "{reason:?} {tab}"
            );
            if reconnect {
                assert!(
                    withdrawn(&engine, &busy),
                    "{reason:?}: the browser's busy goes"
                );
            }
            drain(&mut engine, std::time::Duration::from_millis(300));
            assert!(
                !engine.tab_is_live(crate::ids::TabIdRef::new(tab)),
                "{reason:?} {tab}: it never launched"
            );
        }
    }
}

/// A start that waits whose agent is being deleted when it may go ahead never
/// launches, and the client that followed it learns it ended.
#[test]
fn a_start_that_may_go_ahead_while_its_agent_is_deleted_ends() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    parked_start(
        &mut engine,
        root.path(),
        WaitReason::Folder,
        "t2",
        tab_kind(),
    );
    engine.closing_sessions.insert("second".to_string());

    probe_folders(&mut engine, &["first", "second"]);
    assert!(engine.parked_launches().is_empty());
    assert_eq!(
        followed(&engine, "t2"),
        crate::operations::OperationState::Failed
    );
    assert!(!engine.tab_is_live(crate::ids::TabIdRef::new("t2")));
}

/// The server's stop of the first tab of an agent with nothing running
/// stops the agent as the engine's stop does: the start that waits, in its
/// first tab or another, never launches, and the stop says so.
#[test]
fn the_servers_stop_of_a_first_tab_cancels_every_waiting_start_of_its_agent() {
    for tab in ["second-slot", "t2"] {
        let (mut engine, _tmp) = test_engine();
        let root = tempfile::tempdir().expect("root");
        let kind = if tab == "t2" {
            tab_kind()
        } else {
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: "Resumed.".into(),
            }
        };
        parked_start(&mut engine, root.path(), WaitReason::Folder, tab, kind);

        let said = engine
            .apply_wire(crate::wire::WireCommand::KillSessionPty {
                session_id: "second".to_string(),
            })
            .expect("answered")
            .status
            .expect("a status")
            .message;
        assert!(engine.parked_launches().is_empty(), "{tab}");
        assert!(
            said.contains("was stopped before it started"),
            "{tab}: {said}"
        );
        drain(&mut engine, std::time::Duration::from_millis(300));
        assert!(
            !engine.tab_is_live(crate::ids::TabIdRef::new(tab)),
            "{tab}: it never launched"
        );
    }
}

/// Stopping one tab's waiting start leaves alone what the agent's other
/// starting tab shows, in a browser and to a client.
#[test]
fn stopping_one_waiting_start_leaves_the_other_tabs_start_alone() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    parked_start(
        &mut engine,
        root.path(),
        WaitReason::Folder,
        "second-slot",
        crate::worker::AgentLaunchKind::Reconnect {
            status_message: "Resumed.".into(),
        },
    );
    let busy = web_reconnect_busy(&mut engine, "second");
    let session = engine.session_by_id("second").cloned().expect("agent");
    let request = engine.build_tab_launch_request(
        crate::ids::TabId::new("t2"),
        Some(ProviderKind::new("mycli")),
        session,
        ConversationStart::Resume,
        (24, 80),
        tab_kind(),
    );
    follow(&engine, "t2");
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    assert_eq!(engine.parked_launches().len(), 2);

    assert!(engine.kill_tab_runtime("t2").killed);
    assert!(
        engine.pending_web_launch_ops.contains_key("second"),
        "the first tab's start keeps its browser busy"
    );
    assert!(!withdrawn(&engine, &busy));
    assert_eq!(
        followed(&engine, "second-slot"),
        crate::operations::OperationState::Running
    );
    assert_eq!(
        followed(&engine, "t2"),
        crate::operations::OperationState::Failed
    );
}

/// A folder that cannot be read keeps what dux learned of where it leads;
/// only a folder that is gone drops it.
#[test]
fn a_folder_that_cannot_be_read_keeps_where_it_leads() {
    use std::os::unix::fs::PermissionsExt as _;
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    let folder = root.path().join("real");
    std::fs::create_dir(&folder).expect("folder");
    let locked = root.path().join("locked");
    std::fs::create_dir(&locked).expect("locked");
    let link = locked.join("link");
    std::os::unix::fs::symlink(&folder, &link).expect("link");
    agent_in(&mut engine, "first", &folder, "mycli");
    agent_in(&mut engine, "second", &link, "mycli");
    let (folder, link) = (
        folder.to_string_lossy().to_string(),
        link.to_string_lossy().to_string(),
    );
    probe_folders(&mut engine, &["first", "second"]);
    assert!(crate::engine::real_folders::same_known_folder(
        &folder, &link
    ));

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");
    probe_folders(&mut engine, &["second"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlock");
    assert!(
        crate::engine::real_folders::same_known_folder(&folder, &link),
        "an unreadable folder keeps the earlier answer"
    );
}

/// The spellings dux keeps where they lead, as the next start of dux reads them.
fn kept_spellings(engine: &Engine) -> Vec<String> {
    let mut kept: Vec<String> = engine
        .session_store
        .app_states_with_prefix("real_folder:")
        .expect("kept")
        .into_iter()
        .map(|(key, _)| key["real_folder:".len()..].to_string())
        .collect();
    kept.sort();
    kept
}

/// dux keeps where the folder of every agent leads, a managed one's too, and
/// its next start drops what belongs to no agent any more.
#[test]
fn where_a_folder_leads_is_kept_only_for_an_agents_folder() {
    use crate::engine::test_support::{sample_project, sample_session};
    let tmp = crate::test_scratch::ScratchDir::new();
    let root = tempfile::tempdir().expect("root");
    let (folder, _) = folder_and_link(root.path());
    let worktree = root.path().join("worktree");
    std::fs::create_dir(&worktree).expect("worktree");
    let folder_text = folder.to_string_lossy().to_string();
    let worktree_text = worktree.to_string_lossy().to_string();
    {
        let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
        engine
            .projects
            .push(sample_project("p1", &root.path().to_string_lossy()));
        let mut managed = sample_session("managed", "p1", "feat");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine
            .session_store
            .create_session(&managed)
            .expect("persist");
        engine.sessions.push(managed);
        agent_in(&mut engine, "first", &folder, "mycli");
        engine
            .session_store
            .set_app_state("real_folder:/gone/agent", "/gone/real")
            .expect("kept by an agent deleted since");
        probe_folders(&mut engine, &["managed", "first"]);
        assert_eq!(
            kept_spellings(&engine),
            vec![
                "/gone/agent".to_string(),
                folder_text.clone(),
                worktree_text.clone()
            ]
        );
    }
    let mut engine = crate::engine::test_support::test_engine_at(tmp.path());
    engine.sessions = engine.session_store.load_sessions().expect("agents");
    engine.normalize_restored_sessions();
    assert_eq!(kept_spellings(&engine), vec![folder_text, worktree_text]);
    drain(&mut engine, std::time::Duration::from_millis(300));
}

/// A folder that never answers holds back only the starts that read it: an
/// agent that has nothing to do with it starts as soon as its own folders
/// answer.
#[test]
fn a_folder_that_never_answers_does_not_hold_back_an_unrelated_agent() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let (_, second) = link_pair(&mut engine, root.path());
    untracked(&mut engine, "other", "othercli", Some(&["--continue"]));
    for id in ["stranger", "neighbour"] {
        let mut agent = agent_in(&mut engine, id, elsewhere.path(), "other");
        agent.started_providers = vec!["other".to_string()];
        engine.sessions.retain(|session| session.id != id);
        engine.sessions.push(agent);
    }
    // The look at the link hangs, as on a dead network drive.
    engine.mark_in_flight(crate::engine::InFlightKey::FolderRepoProbe(
        "second".to_string(),
    ));
    reopen_parked(&mut engine, second);

    let stranger = engine.session_by_id("stranger").cloned().expect("agent");
    let request = engine.build_agent_launch_request(
        stranger,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    drain(&mut engine, std::time::Duration::from_millis(500));
    let waiting: Vec<&str> = engine
        .parked_launches()
        .iter()
        .map(|request| request.session.id.as_str())
        .collect();
    assert_eq!(waiting, ["second"], "the stranger went ahead");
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
    assert!(request.plan.awaiting.is_some(), "the decision waits");
    let config = engine.config.providers.commands["mine"].clone();
    engine.provider_commands.learn(
        super::provider_commands::provider_cli_key(&config).expect("a key"),
        Recognition::Unanswered,
    );
    probe_folders(&mut engine, &["first", "second"]);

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

/// An agent whose neighbour's folder is on a dead drive reopens at startup:
/// its start waits five seconds for that folder, as before, and then goes on;
/// dux says nothing of the drive until it has been silent ten seconds, and
/// then one message names it.
#[test]
fn a_reopen_beside_a_silent_neighbour_waits_five_seconds_and_one_message_names_it() {
    let (mut engine, _tmp) = test_engine();
    let root = tempfile::tempdir().expect("root");
    untracked(&mut engine, "mycli", "mycli", Some(&["--continue"]));
    let (near_folder, far_folder) = (root.path().join("near"), root.path().join("far"));
    for folder in [&near_folder, &far_folder] {
        std::fs::create_dir(folder).expect("folder");
    }
    let mut near = agent_in(&mut engine, "near", &near_folder, "mycli");
    let mut far = agent_in(&mut engine, "far", &far_folder, "mycli");
    near.started_providers = vec!["mycli".to_string()];
    far.started_providers = vec!["mycli".to_string()];
    engine.sessions = vec![near.clone(), far];
    let silenced = crate::folder_wait::silence(&far_folder);
    engine.normalize_restored_sessions();

    reopen_parked(&mut engine, near);
    drain(&mut engine, std::time::Duration::from_millis(300));
    engine
        .real_folders
        .age_waits_for_tests(std::time::Duration::from_secs(5));
    engine.poll_folder_look_waits();
    drain(&mut engine, std::time::Duration::from_millis(300));
    assert!(
        engine.parked_launches().is_empty(),
        "the reopen waited past five seconds"
    );
    engine.poll_start_folders();
    assert_eq!(
        engine.unsaid_notices().len(),
        0,
        "a cold disk is no dead drive"
    );

    silenced.pass_the_wait();
    engine.poll_start_folders();
    engine.poll_folder_look_waits();
    let far_text = far_folder.display().to_string();
    let said: Vec<String> = engine
        .unsaid_notices()
        .into_iter()
        .map(|notice| notice.message)
        .filter(|message| message.contains(&far_text))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
}
