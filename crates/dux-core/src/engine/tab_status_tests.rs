//! A tab's status comes from what its CLI reports through OSC 7501 once it has
//! a record, and from dux's guess while it has none.

use std::time::{Duration, Instant};

use crate::config::ProviderCommandConfig;
use crate::engine::Engine;
use crate::engine::test_support::test_engine;
use crate::ids::{TabId, TabIdRef};
use crate::pty::PtyClient;

const TAB: &str = "s1";

/// How long a block lasts before it counts.
const BLOCK_LASTS: Duration = Duration::from_millis(500);

/// A stand-in CLI in tab [`TAB`]: whatever line the test types, it prints back
/// unchanged, so the test decides what it reports and when.
fn fake_cli(engine: &mut Engine, script: &str) -> tempfile::TempDir {
    spawn_cli(engine, script, &ProviderCommandConfig::default())
}

/// [`fake_cli`], launched as a tab of `provider` is.
fn spawn_cli(
    engine: &mut Engine,
    script: &str,
    provider: &ProviderCommandConfig,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    let args = vec!["-c".to_string(), script.to_string()];
    let client = PtyClient::spawn_with_env_opts(
        "/bin/sh",
        &args,
        dir.path(),
        5,
        80,
        100,
        crate::pty::PtySpawnOptions {
            env: &[],
            track_agent_signals: true,
            conversation_reports_of: None,
            answers_status_question: crate::program_status::launch_listens(provider),
            identity: &crate::term_identity::TerminalIdentity::default(),
            agent_environment: None,
        },
    )
    .expect("spawn the stand-in");
    wait_for("the stand-in to start", || client.has_output());
    engine.providers.insert(TabId::new(TAB), client);
    dir
}

/// A stand-in that prints back every line it reads.
fn echoing_cli(engine: &mut Engine) -> tempfile::TempDir {
    fake_cli(engine, "stty -echo; printf ready; exec cat")
}

fn client(engine: &Engine) -> &PtyClient {
    engine
        .providers
        .get(TabIdRef::new(TAB))
        .expect("the tab runs")
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Have the stand-in print `before` and then the report `body`, and wait until
/// its records changed.
fn say_after(engine: &Engine, before: &str, body: &str) {
    let seen = client(engine).program_status().generation();
    client(engine)
        .write_bytes(format!("{before}\x1b]7501;{body}\x07\n").as_bytes())
        .expect("type into the stand-in");
    wait_for(body, || {
        client(engine).program_status().generation() != seen
    });
}

fn say(engine: &Engine, body: &str) {
    say_after(engine, "", body);
}

#[test]
fn a_tab_that_says_it_works_is_working_with_a_still_screen() {
    let (mut engine, _tmp) = test_engine();
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(engine.is_agent_streaming(TAB));
}

#[test]
fn once_a_tab_reported_its_screen_and_bell_decide_nothing() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    engine.config.ui.attention_on_bell = true;
    let _cli = echoing_cli(&mut engine);
    say_after(&engine, "\x07", "state=idle");
    engine.pty_activity.insert(TAB.to_string(), Instant::now());
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB), "the bell decides nothing");
    assert!(
        !engine.is_agent_streaming(TAB),
        "the moving screen decides nothing"
    );
}

#[test]
fn a_tab_with_no_record_left_is_guessed_as_today() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    engine.config.ui.attention_on_bell = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=idle");
    engine.poll_agent_signals();
    say_after(&engine, "\x07", "state=clear");
    engine.pty_activity.insert(TAB.to_string(), Instant::now());
    engine.poll_agent_signals();
    assert!(engine.is_agent_streaming(TAB), "the screen moved");
    assert!(engine.tab_needs_attention(TAB), "the bell rang");
}

#[test]
fn blocked_needs_the_person_once_it_lasted_and_until_the_cli_says_otherwise() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=blocked:kind=permission");
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "a block that has not lasted counts for nothing yet"
    );
    assert!(
        engine.is_agent_streaming(TAB),
        "until then the tab shows what it showed before"
    );
    std::thread::sleep(BLOCK_LASTS);
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB));
    assert!(!engine.is_agent_streaming(TAB));

    engine.note_agent_viewed(TAB);
    engine.note_pty_input(TAB);
    engine.poll_agent_signals();
    assert!(
        engine.tab_needs_attention(TAB),
        "looking and typing do not end a block"
    );

    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
}

#[test]
fn a_block_ended_before_it_lasted_never_needs_the_person() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=blocked");
    engine.poll_agent_signals();
    say(&engine, "state=working");
    std::thread::sleep(BLOCK_LASTS);
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
    assert!(engine.is_agent_streaming(TAB));
}

#[test]
fn a_finished_turn_needs_the_person_until_they_look() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=done");
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB));
    assert!(!engine.is_agent_streaming(TAB));
    engine.note_agent_viewed(TAB);
    assert!(!engine.tab_needs_attention(TAB));

    say(&engine, "state=done:app=again");
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "a repeated finish raises nothing"
    );
}

#[test]
fn a_turn_that_finishes_while_the_person_looks_raises_nothing() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    engine.note_agent_viewed(TAB);
    say(&engine, "state=done");
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
}

#[test]
fn a_tab_whose_program_ended_has_no_status_from_a_report() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=done");
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB));
    client(&engine)
        .write_bytes(b"\x04")
        .expect("end the stand-in's input");
    wait_for("the stand-in to end", || client(&engine).is_exited());
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
}

// `setsid` is a Linux command; macOS does not ship it.
#[cfg(target_os = "linux")]
#[test]
fn a_program_that_ended_has_no_status_while_its_child_keeps_the_terminal() {
    let (mut engine, _tmp) = test_engine();
    let _cli = fake_cli(
        &mut engine,
        "stty -echo; setsid sh -c 'printf ready; exec sleep 5' & exec cat",
    );
    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(engine.is_agent_streaming(TAB));
    client(&engine)
        .write_bytes(b"\x04")
        .expect("end the stand-in's input");
    let program = engine
        .providers
        .get_mut(TabIdRef::new(TAB))
        .expect("the tab runs");
    wait_for("the stand-in to be reaped", || program.try_wait().is_some());
    assert!(!client(&engine).is_exited(), "the child keeps it open");
    engine.poll_agent_signals();
    assert!(!engine.is_agent_streaming(TAB));
}

#[test]
fn the_bell_of_a_tab_that_reports_is_not_kept_for_when_it_stops() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    engine.config.ui.attention_on_bell = true;
    let _cli = echoing_cli(&mut engine);
    say_after(&engine, "\x07", "state=idle");
    engine.poll_agent_signals();
    say(&engine, "state=clear");
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "the bell rang while the reports decided, so it raised nothing"
    );
}

#[test]
fn a_finished_turn_stops_needing_the_person_when_the_cli_goes_on_by_itself() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=done");
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB));
    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
    say(&engine, "state=done");
    engine.poll_agent_signals();
    assert!(
        engine.tab_needs_attention(TAB),
        "its next end needs the person again"
    );
}

#[test]
fn a_tab_of_a_provider_whose_status_is_not_tracked_is_guessed() {
    let provider = ProviderCommandConfig {
        track_status: Some(false),
        ..ProviderCommandConfig::default()
    };
    let (mut engine, _tmp) = test_engine();
    let _cli = spawn_cli(&mut engine, "stty -echo; printf ready; exec cat", &provider);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(!engine.is_agent_streaming(TAB), "no report counts");
}

#[test]
fn an_opencode_whose_conversation_dux_does_not_track_is_guessed() {
    let (mut engine, _tmp) = test_engine();
    let _cli = echoing_cli(&mut engine);
    let opencode = ProviderCommandConfig {
        command: "/usr/local/bin/opencode".to_string(),
        ..ProviderCommandConfig::default()
    };
    engine.pinned_provider_configs.insert(
        TabId::new(TAB),
        crate::engine::PinnedProviderConfig {
            config: opencode,
            retired: false,
        },
    );
    say(&engine, "state=working");
    say(&engine, "state=working:id=ses_a");
    engine.poll_agent_signals();
    assert!(
        !engine.is_agent_streaming(TAB),
        "with no conversation dux knows, no record is the tab's"
    );
}

#[test]
fn a_turn_whose_record_goes_with_nobody_at_the_tab_needs_the_person() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=idle");
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB), "idle after working");
    engine.note_agent_viewed(TAB);
    assert!(!engine.tab_needs_attention(TAB));
    engine.agent_viewed.clear();

    say(&engine, "state=working");
    engine.poll_agent_signals();
    say(&engine, "state=clear");
    engine.poll_agent_signals();
    assert!(
        engine.tab_needs_attention(TAB),
        "the record gone after working, carried by the guess"
    );
}

#[test]
fn a_turn_that_ends_while_the_person_types_raises_nothing() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    say(&engine, "state=working");
    engine.poll_agent_signals();
    engine.note_pty_input(TAB);
    say(&engine, "state=idle");
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
}

/// Pin the tab's launch as one of `command`, which names the CLI it runs.
fn launched_as(engine: &mut Engine, command: &str) {
    engine.pinned_provider_configs.insert(
        TabId::new(TAB),
        crate::engine::PinnedProviderConfig {
            config: ProviderCommandConfig {
                command: command.to_string(),
                ..ProviderCommandConfig::default()
            },
            retired: false,
        },
    );
}

#[test]
fn a_codex_notification_while_it_works_needs_the_person_until_they_type() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    launched_as(&mut engine, "codex");
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say_after(
        &engine,
        "\x1b]9;Codex wants your answer\x07",
        "state=working:app=x",
    );
    engine.poll_agent_signals();
    assert!(engine.tab_needs_attention(TAB));
    assert!(engine.is_agent_streaming(TAB), "it works on");
    engine.note_pty_input(TAB);
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB), "the person typed");

    say_after(
        &engine,
        "\x1b]9;Codex wants your answer\x07",
        "state=working:app=y",
    );
    engine.poll_agent_signals();
    say(&engine, "state=done");
    engine.pty_input.clear();
    engine.agent_viewed.clear();
    engine.poll_agent_signals();
    say(&engine, "state=working");
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "the next state ended the question"
    );

    say_after(
        &engine,
        "\x1b]9;Codex needs your approval\x07",
        "state=blocked:kind=permission",
    );
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "a notification beside a block asks nothing before the block has lasted"
    );
}

#[test]
fn a_codex_question_while_the_person_is_at_the_tab_marks_nothing() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    launched_as(&mut engine, "codex");
    say(&engine, "state=working");
    engine.poll_agent_signals();
    engine.note_agent_viewed(TAB);
    say_after(
        &engine,
        "\x1b]9;Codex wants your answer\x07",
        "state=working:app=x",
    );
    engine.poll_agent_signals();
    assert!(
        !engine.tab_needs_attention(TAB),
        "the person saw the question as it came"
    );
}

#[test]
fn another_clis_notification_while_it_works_decides_nothing() {
    let (mut engine, _tmp) = test_engine();
    engine.config.ui.attention_indicator = true;
    let _cli = echoing_cli(&mut engine);
    launched_as(&mut engine, "claude");
    say(&engine, "state=working");
    engine.poll_agent_signals();
    say_after(
        &engine,
        "\x1b]9;Claude needs your permission\x07",
        "state=working:app=x",
    );
    engine.poll_agent_signals();
    assert!(!engine.tab_needs_attention(TAB));
}
