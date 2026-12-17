//! A CLI that gives only its two names: the smallest file a new CLI needs.

mod acme;
mod conformance;

use super::*;
use crate::conversation::CliIdentity;
use crate::model::{ConversationStart, ProviderKind};
use acme::Acme;

#[test]
fn the_smallest_file_the_contributors_page_shows_is_the_one_the_tests_compile() {
    let page = include_str!("README.md");
    let shown = page
        .split("```rust\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("the page shows a file in a rust block");
    assert_eq!(shown, include_str!("tests/acme.rs"));
}

/// The launch of the first tab of an agent on provider `acme`, whose command dux
/// knows as `acme` at version 3.1, started as `start`.
fn launch(acme: KnownCli, start: ConversationStart) -> crate::worker::AgentLaunchRequest {
    launch_known_as(Some(acme), start)
}

/// The launch of the first tab of an agent on provider `acme`, whose command dux knows
/// as `known` at version 3.1, or has not asked yet, started as `start`.
fn launch_known_as(
    known: Option<KnownCli>,
    start: ConversationStart,
) -> crate::worker::AgentLaunchRequest {
    let (mut engine, _scratch) = crate::engine::test_support::test_engine();
    let config = crate::config::ProviderCommandConfig {
        command: "acme-wrapper".to_string(),
        args: vec!["--mine".to_string()],
        resume_args: Some(vec!["--again".to_string()]),
        cli: Some("acme".to_string()),
        ..crate::config::ProviderCommandConfig::default()
    };
    engine
        .config
        .providers
        .commands
        .insert("acme".to_string(), config);
    if let Some(acme) = known {
        engine.know_provider_cli_for_tests("acme", acme, "3.1");
    }
    let mut session = crate::engine::test_support::sample_session("s1", "p1", "feat");
    session.provider = ProviderKind::new("acme");
    session.started_providers = vec!["acme".to_string()];
    engine.sessions.push(session.clone());
    engine.build_tab_launch_request(
        crate::ids::TabId::new("s1-slot"),
        Some(ProviderKind::new("acme")),
        session,
        start,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    )
}

#[test]
fn a_cli_that_gives_only_its_names_is_found_by_name_and_runs_as_configured() {
    let acme = stand_ins::register(&Acme);
    assert_eq!(KnownCli::by_name("acme"), Some(acme));
    assert_eq!(
        crate::conversation::recognise::named_cli("acme-wrapper", Some("acme")),
        Some(acme)
    );
    assert_eq!(acme.to_string(), "acme");
    for (start, args) in [
        (ConversationStart::Fresh, vec!["--mine"]),
        (ConversationStart::Resume, vec!["--mine", "--again"]),
    ] {
        let mut request = launch(acme, start);
        assert_eq!(request.plan.cli, None, "{start:?}");
        assert!(request.plan.env.is_empty(), "{start:?}");
        assert_eq!(
            crate::conversation::prepare_launch(&mut request, &[]).args,
            args,
            "{start:?}"
        );
    }
}

#[test]
fn no_question_about_a_cli_whose_conversations_dux_does_not_keep_panics() {
    let acme = KnownCli::new(&Acme);
    let id = ConversationId::parse("abc").expect("an id");
    let words = vec!["--resume".to_string(), "abc".to_string()];
    let identity = CliIdentity {
        cli: acme,
        version: Version::new(&[3, 1]),
    };
    assert!(!identity.is_tracked_version());
    assert_eq!(acme.first_tracked_version(), None);
    assert_eq!(acme.display_name(), "Acme");
    assert_eq!(acme.update_switch_args(), [""; 0]);
    assert!(!acme.keeps_conversations());
    assert_eq!(acme.other_command_names(), [""; 0]);
    assert_eq!(
        acme.version_in(&["acme", "3.1"], AskedAs::AnotherCli),
        Version::parse("3.1")
    );
    assert_eq!(acme.version_in(&["3.1"], AskedAs::ThisCli), None);
    assert_eq!(acme.own_variables(), [""; 0]);
    assert_eq!(acme.conversation_marks(), [""; 0]);
    assert_eq!(acme.shipped_provider(), None);
    assert!(!acme.fills_unset_in_own_block());
    assert!(!acme.follows_recreated_folder());
    assert_eq!(acme.attachment_char_limit(), None);
    assert!(!acme.hook_needs_approval());
    assert_eq!(acme.report_osc(), None);
    assert!(!acme.is_report_title(b"abc"));
    assert!(matches!(
        acme.read_report(b"abc", "secret"),
        TerminalReport::Unread
    ));
    assert!(!acme.continues_from_before());
    assert_eq!(acme.earlier_conversations_command(), None);
    assert_eq!(acme.new_conversation_id(), None);
    assert!(!acme.reports_only_over_socket());
    assert!(!acme.first_report_confirms_reopen());
    assert!(!acme.missing_reopen_opens_another());
    assert_eq!(acme.create_args(Some(&id)), Vec::<String>::new());
    assert_eq!(acme.reopen_args(&id), Vec::<String>::new());
    assert_eq!(acme.resume_command_args(&id), Vec::<String>::new());
    assert_eq!(acme.continue_args(), Vec::<String>::new());
    assert!(!acme.chosen_id_taken(&id, &words));
    assert_eq!(acme.untracking_arg(&words), None);
    assert_eq!(acme.plain_continue_args(), [[""; 0]; 0]);
    assert_eq!(acme.missing_wording(&words), MissingWording::DidNotOpen);
    assert!(!acme.may_leave_out_duxs_options(&words));
    assert!(!acme.refused_duxs_options(&words));
    assert!(acme.leave_out_duxs_options().is_none());
    assert!(!acme.tracked_only_with_duxs_options());
    assert!(!acme.duxs_options_left_out());
    assert!(!acme.report_runs_apart());
    assert_eq!(acme.command_to_become(), None);
    let env = helper::HelperEnv {
        token: Some("secret".to_string()),
        time_ms: 1,
    };
    assert_eq!(
        acme.helper_answer(&serde_json::json!({ "session_id": "abc" }), &env),
        helper::HelperAnswer::default()
    );
    let mut request = launch(acme, ConversationStart::Fresh);
    assert!(acme.follow(&request).is_none());
    assert_eq!(acme.prepare_launch(&mut request, &[]).args, ["--mine"]);
}

#[test]
fn a_cli_whose_conversations_dux_does_not_keep_starts_before_its_version_is_known() {
    stand_ins::register(&Acme);
    let request = launch_known_as(None, ConversationStart::Resume);
    assert_eq!(request.plan.awaiting, None, "nothing waits for its version");
    assert_eq!(request.plan.cli, None);
    assert_eq!(
        crate::conversation::prepare_launch(&mut { request }, &[]).args,
        ["--mine", "--again"]
    );
}

#[test]
fn the_second_tab_of_a_cli_that_keeps_no_conversations_does_not_return_at_startup() {
    stand_ins::register(&Acme);
    let returning = |cli: Option<&str>| -> Vec<String> {
        let (mut engine, scratch) = crate::engine::test_support::test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let config = crate::config::ProviderCommandConfig {
            command: "acme-wrapper".to_string(),
            resume_args: Some(vec!["--again".to_string()]),
            cli: cli.map(str::to_string),
            ..crate::config::ProviderCommandConfig::default()
        };
        engine
            .config
            .providers
            .commands
            .insert("acme".to_string(), config);
        let mut session = crate::engine::test_support::sample_session("s1", "p1", "feat");
        session.provider = ProviderKind::new("acme");
        session.auto_reopen_enabled = true;
        // A folder of its own: dux remembers for the whole process that a folder is gone,
        // and the sample session's is the same in every test.
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = scratch.path().display().to_string();
        let first = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine.agent_tabs.insert(
            crate::ids::TabId::new("t2"),
            crate::model::AgentTab {
                id: "t2".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("acme"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        engine
            .tabs_wanted_running
            .extend([first, crate::ids::TabId::new("t2")]);
        engine
            .auto_reopen_candidates()
            .into_iter()
            .map(|tab| tab.tab_id.into_string())
            .collect()
    };
    assert_eq!(returning(None), ["s1-slot"], "an unknown command");
    assert_eq!(returning(Some("acme")), ["s1-slot"], "Acme, by name");
}
