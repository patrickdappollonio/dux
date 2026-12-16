//! How dux starts and follows Claude conversations.
//!
//! dux chooses a new conversation's id and passes it with `--session-id`, and
//! reopens one with `--resume`. Each launch also gets `--settings` with two
//! hooks, `SessionStart` and `UserPromptSubmit`, that run
//! `dux report-conversation claude`. The helper answers with a
//! `terminalSequence`: Claude writes it to the tab's terminal itself, as an
//! icon name holding a line signed with the launch's secret that names Claude's
//! own process. A hook has no terminal of its own, and a background copy of the
//! conversation (`/fork`, `/background`) writes into its own terminal, so only
//! the tab's own Claude reaches the tab. Claude ignores the `terminalSequence`
//! of an `async` hook, so dux's hooks are synchronous.
//!
//! Claude keeps only the last `--settings` it is given, whole, so dux merges
//! its hooks into the person's own `--settings` on the launch worker, where
//! reading their file is allowed.

use std::path::Path;

use serde_json::Value;

use super::{ConversationId, KnownCli, MissingWording, ReportEvent};

/// Whether dux keeps Claude's conversations.
pub(super) const TRACKED: bool = true;

/// Whether an agent that ran it before continues its earlier conversation once.
pub(super) const CONTINUES_FROM_BEFORE: bool = true;

/// Whether dux chooses a new conversation's id.
pub(super) const PICKS_ID: bool = true;

/// `resume_args` that are the plain "continue", besides the shipped `--continue`.
pub(super) const PLAIN_CONTINUE: &[&[&str]] = &[&["-c"]];

/// What Claude says when a conversation does not open, and how dux words it.
pub(super) const SENTENCES: &[(&str, MissingWording)] = &[
    ("No conversation found", MissingWording::Gone),
    (
        "is running in the background",
        MissingWording::OpenElsewhere,
    ),
];

/// What Claude says when a new conversation's id already has a transcript.
const ID_TAKEN: &str = "is already in use";

/// The option that carries settings for one launch.
const SETTINGS_OPTION: &str = "--settings";

/// The update switch: Claude does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("DISABLE_AUTOUPDATER", "1");

/// How long Claude waits for dux's hook, in seconds.
const HOOK_TIMEOUT_SECONDS: u64 = 5;

/// The hook events dux adds a hook to.
const HOOK_EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

/// The most of the person's settings file dux reads.
const SETTINGS_FILE_LIMIT: u64 = 1024 * 1024;

/// The person's arguments that choose which conversation Claude runs.
const CHOOSES_CONVERSATION: super::ArgNames = super::ArgNames {
    long: &[
        "--continue",
        "--resume",
        "--session-id",
        "--fork-session",
        "--from-pr",
        "--teleport",
        "--cloud",
        "--environment",
        "--desktop",
        "--worktree",
    ],
    short: &['c', 'r', 'w'],
};

/// The person's arguments that run Claude without a screen.
const RUNS_WITHOUT_SCREEN: super::ArgNames = super::ArgNames {
    long: &["--bg", "--background", "--print"],
    short: &['p'],
};

pub(super) fn create_args(id: Option<&ConversationId>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(id) = id {
        args.extend(["--session-id".to_string(), id.to_string()]);
    }
    args.extend(settings_args());
    args
}

pub(super) fn reopen_args(id: &ConversationId) -> Vec<String> {
    let mut args = vec!["--resume".to_string(), id.to_string()];
    args.extend(settings_args());
    args
}

/// dux's arguments after the provider's own "continue": the hooks, so the first
/// message names the conversation it continued.
pub(super) fn continue_args() -> Vec<String> {
    settings_args()
}

pub(super) fn resume_command_args(id: &ConversationId) -> Vec<String> {
    vec!["--resume".to_string(), id.to_string()]
}

pub(super) fn launch_variables(secret: &str) -> Vec<(String, String)> {
    let mut variables = vec![(NO_UPDATE.0.to_string(), NO_UPDATE.1.to_string())];
    variables.extend(super::report::report_variables(secret));
    variables
}

pub(super) fn untracking_arg(args: &[String]) -> Option<super::UntrackingArg> {
    super::first_untracking_arg(args, &CHOOSES_CONVERSATION, &RUNS_WITHOUT_SCREEN)
}

/// Whether the run's last lines say the id dux chose for a new conversation
/// already has one.
pub(super) fn chosen_id_taken(excerpt: &[String]) -> bool {
    excerpt.iter().any(|line| line.contains(ID_TAKEN))
}

/// The hook's answer: a signed line naming Claude's own process, the hook's
/// parent, which writes it to the tab's terminal.
pub(super) fn helper_answer(
    input: &Value,
    env: &super::helper::HelperEnv,
) -> super::helper::HelperAnswer {
    super::helper::HelperAnswer {
        report: None,
        output: terminal_answer(input, env, std::os::unix::process::parent_id()),
    }
}

/// The `terminalSequence` answer for `input`, signed as process `claude_pid`;
/// `None` for a subagent's hook, an event dux does not follow, an invalid id or
/// a launch without a secret.
fn terminal_answer(
    input: &Value,
    env: &super::helper::HelperEnv,
    claude_pid: u32,
) -> Option<String> {
    if input.get("agent_id").is_some() {
        return None;
    }
    let used = match input.get("hook_event_name")?.as_str()? {
        "UserPromptSubmit" => true,
        "SessionStart" => matches!(
            input.get("source").and_then(Value::as_str),
            Some("resume" | "fork")
        ),
        _ => return None,
    };
    let id = ConversationId::parse(input.get("session_id")?.as_str()?)?;
    let token = env.token.as_deref()?;
    let line = super::report::signed_line(
        KnownCli::Claude,
        claude_pid,
        env.time_ms,
        &ReportEvent::Showing { id, used },
        token,
    );
    let answer = serde_json::json!({ "terminalSequence": format!("\u{1b}]1;{line}\u{7}") });
    Some(format!("{answer}\n"))
}

/// The answer the helper of a launch whose secret is `secret` gives Claude
/// process `claude_pid` for `input`, for tests elsewhere.
#[cfg(test)]
pub(crate) fn terminal_answer_for_tests(
    input: &Value,
    secret: &str,
    claude_pid: u32,
) -> Option<String> {
    let env = super::helper::HelperEnv {
        token: Some(secret.to_string()),
        time_ms: 1,
    };
    terminal_answer(input, &env, claude_pid)
}

/// `--settings` with dux's hooks, or nothing when dux does not know its own path.
fn settings_args() -> Vec<String> {
    super::report::report_binary().map_or_default(|binary| {
        vec![
            SETTINGS_OPTION.to_string(),
            dux_settings(binary).to_string(),
        ]
    })
}

/// dux's settings: one hook group per followed event, running `binary`.
fn dux_settings(binary: &Path) -> Value {
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS
        .iter()
        .map(|event| (event.to_string(), Value::Array(vec![hook_group(binary)])))
        .collect();
    serde_json::json!({ "hooks": hooks })
}

/// The hook group that runs the helper at `binary`.
fn hook_group(binary: &Path) -> Value {
    let command = format!(
        "{} {} {}",
        shell_quoted(&binary.to_string_lossy()),
        super::helper::SUBCOMMAND,
        KnownCli::Claude.as_str()
    );
    serde_json::json!({
        "hooks": [{ "type": "command", "command": command, "timeout": HOOK_TIMEOUT_SECONDS }]
    })
}

/// `text` as one single-quoted shell word.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Why dux could not add its hooks to the person's own `--settings`.
#[derive(Debug)]
pub(crate) struct SettingsUnread(String);

impl std::fmt::Display for SettingsUnread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The launch's arguments with dux's `--settings`, the last two, merged into
/// the person's own: Claude keeps only the last `--settings`. Their value is
/// JSON or a file, a relative one read from `folder`. When theirs cannot be
/// read, theirs stay as they are and dux's hooks are left out.
pub(super) fn settle_args(
    args: Vec<String>,
    folder: &Path,
) -> (Vec<String>, Option<SettingsUnread>) {
    match super::report::report_binary() {
        Some(binary) => settle_with(args, folder, binary),
        None => (args, None),
    }
}

/// [`settle_args`] for dux's hooks running `binary`.
fn settle_with(
    mut args: Vec<String>,
    folder: &Path,
    binary: &Path,
) -> (Vec<String>, Option<SettingsUnread>) {
    let ours = dux_settings(binary);
    let ours_text = ours.to_string();
    let n = args.len();
    if n < 2 || args[n - 2] != SETTINGS_OPTION || args[n - 1] != ours_text {
        return (args, None);
    }
    args.truncate(n - 2);
    let (rest, theirs) = take_settings(&args);
    let Some(theirs) = theirs else {
        args.extend([SETTINGS_OPTION.to_string(), ours_text]);
        return (args, None);
    };
    match read_settings(&theirs, folder).and_then(|value| merged(value, &ours)) {
        Ok(value) => {
            let mut settled = rest;
            settled.extend([SETTINGS_OPTION.to_string(), value.to_string()]);
            (settled, None)
        }
        Err(why) => (args, Some(why)),
    }
}

/// `args` without any `--settings`, and the value of the last one, the one
/// Claude keeps.
fn take_settings(args: &[String]) -> (Vec<String>, Option<String>) {
    let mut rest = Vec::with_capacity(args.len());
    let mut value = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == SETTINGS_OPTION {
            value = Some(words.next().cloned().unwrap_or_default());
        } else if let Some(joined) = word
            .strip_prefix(SETTINGS_OPTION)
            .and_then(|tail| tail.strip_prefix('='))
        {
            value = Some(joined.to_string());
        } else {
            rest.push(word.clone());
        }
    }
    (rest, value)
}

/// The person's settings: `value` itself when it is JSON, else the file it
/// names, relative to `folder`.
fn read_settings(value: &str, folder: &Path) -> Result<Value, SettingsUnread> {
    use std::io::Read as _;
    let text = if value.trim_start().starts_with('{') {
        value.to_string()
    } else {
        let path = folder.join(value);
        let mut text = String::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(SETTINGS_FILE_LIMIT + 1).read_to_string(&mut text))
            .map_err(|err| {
                SettingsUnread(format!("{} could not be read: {err}", path.display()))
            })?;
        if u64::try_from(text.len()).unwrap_or(u64::MAX) > SETTINGS_FILE_LIMIT {
            return Err(SettingsUnread(format!(
                "{} is larger than dux reads",
                path.display()
            )));
        }
        text
    };
    serde_json::from_str(&text)
        .map_err(|err| SettingsUnread(format!("they are not JSON dux reads: {err}")))
}

/// `theirs` with the hook groups of `ours` appended to theirs, event by event.
fn merged(mut theirs: Value, ours: &Value) -> Result<Value, SettingsUnread> {
    let not_table = |what: &str| SettingsUnread(format!("their {what} is not a JSON object"));
    let hooks = theirs
        .as_object_mut()
        .ok_or_else(|| not_table("settings value"))?
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .ok_or_else(|| not_table("hooks"))?;
    for (event, groups) in ours["hooks"].as_object().into_iter().flatten() {
        let list = hooks
            .entry(event.clone())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| SettingsUnread(format!("their {event} hooks are not a JSON list")))?;
        list.extend(groups.as_array().into_iter().flatten().cloned());
    }
    Ok(theirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::helper::HelperEnv;
    use crate::conversation::report::read_signed_line;

    const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
    const CLAUDE_PID: u32 = 4242;
    const INPUTS: &str = include_str!("../../tests/fixtures/claude_hook_inputs.json");

    fn input(name: &str) -> Value {
        let all: Value = serde_json::from_str(INPUTS).expect("the fixture reads");
        all[name].clone()
    }

    fn env() -> HelperEnv {
        HelperEnv {
            token: Some(SECRET.to_string()),
            time_ms: 1_797_355_405_123,
        }
    }

    /// The conversation the answer to `input` reports, read back as dux reads
    /// the line Claude writes.
    fn reported(input: &Value) -> Option<(String, bool)> {
        let output = terminal_answer(input, &env(), CLAUDE_PID)?;
        let answer: Value = serde_json::from_str(&output).expect("the answer is JSON");
        let sequence = answer["terminalSequence"].as_str().expect("a sequence");
        let line = sequence
            .strip_prefix("\u{1b}]1;")
            .and_then(|rest| rest.strip_suffix('\u{7}'))
            .expect("an icon name");
        let report = read_signed_line(line.as_bytes(), SECRET, KnownCli::Claude).expect("signed");
        assert_eq!(report.pid, Some(CLAUDE_PID), "names Claude's process");
        match report.event {
            ReportEvent::Showing { id, used } => Some((id.to_string(), used)),
            ReportEvent::NothingOpen => None,
        }
    }

    #[test]
    fn each_recorded_hook_reports_its_conversation_and_whether_it_holds_a_message() {
        let a = "7890f91e-577b-4040-a6d0-140cd8ec1ef3";
        let b = "64d20be3-f703-449c-81d6-6e2635ad2a42";
        let c = "ab39b19f-0f2a-42f7-bfed-a753b457bd58";
        assert_eq!(reported(&input("startup")), Some((a.into(), false)));
        assert_eq!(reported(&input("prompt")), Some((a.into(), true)));
        assert_eq!(reported(&input("clear")), Some((b.into(), false)));
        assert_eq!(reported(&input("branch")), Some((c.into(), true)));
        assert_eq!(reported(&input("resume")), Some((b.into(), true)));
        assert_eq!(reported(&input("compact")), Some((a.into(), false)));
    }

    #[test]
    fn a_subagents_hook_another_event_or_a_launch_without_a_secret_prints_nothing() {
        let mut subagent = input("prompt");
        subagent["agent_id"] = Value::from("a1b2c3d4");
        subagent["agent_type"] = Value::from("general-purpose");
        assert_eq!(terminal_answer(&subagent, &env(), CLAUDE_PID), None);

        let mut stop = input("prompt");
        stop["hook_event_name"] = Value::from("Stop");
        assert_eq!(terminal_answer(&stop, &env(), CLAUDE_PID), None);

        let mut forged = input("startup");
        forged["session_id"] = Value::from("--resume");
        assert_eq!(terminal_answer(&forged, &env(), CLAUDE_PID), None);

        let no_secret = HelperEnv {
            token: None,
            time_ms: 1,
        };
        assert_eq!(
            terminal_answer(&input("startup"), &no_secret, CLAUDE_PID),
            None
        );
    }

    #[test]
    fn the_helper_names_its_parent_and_posts_nothing() {
        let answer = helper_answer(&input("prompt"), &env());
        assert_eq!(answer.report, None, "the line travels in the terminal only");
        let output = answer.output.expect("an answer");
        assert!(
            output.contains(&format!(
                "DUX1 claude {} ",
                std::os::unix::process::parent_id()
            )),
            "{output}"
        );
    }

    fn ours() -> Value {
        dux_settings(Path::new(BINARY))
    }

    fn groups<'a>(settings: &'a Value, event: &str) -> &'a Vec<Value> {
        settings["hooks"][event].as_array().expect("a list")
    }

    #[test]
    fn dux_settings_hold_a_synchronous_hook_for_each_followed_event() {
        let settings = ours();
        for event in HOOK_EVENTS {
            let hook = &groups(&settings, event)[0]["hooks"][0];
            assert_eq!(
                hook["command"],
                "'/opt/dux'\\''s/dux' report-conversation claude"
            );
            assert_eq!(hook["timeout"], 5);
            assert!(
                hook.get("async").is_none(),
                "Claude ignores an async answer"
            );
        }
    }

    const BINARY: &str = "/opt/dux's/dux";

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    /// A launch's arguments: the person's `theirs`, then dux's create line.
    fn launch(theirs: &[&str]) -> Vec<String> {
        let mut args = words(theirs);
        args.extend(words(&["--session-id", "abc"]));
        args.extend([SETTINGS_OPTION.to_string(), ours().to_string()]);
        args
    }

    /// The one `--settings` value of settled `args`, and the arguments around it.
    fn settled_settings(args: &[String]) -> (Vec<String>, Value) {
        let (rest, value) = take_settings(args);
        let value = value.expect("one --settings");
        (rest, serde_json::from_str(&value).expect("JSON"))
    }

    #[test]
    fn without_settings_of_the_persons_own_duxs_pass_as_they_are() {
        let folder = tempfile::tempdir().expect("folder");
        let args = launch(&["--model", "opus"]);
        let (settled, note) = settle_with(args.clone(), folder.path(), Path::new(BINARY));
        assert_eq!(settled, args);
        assert!(note.is_none());
    }

    #[test]
    fn the_persons_json_settings_keep_their_own_hooks_beside_duxs() {
        let folder = tempfile::tempdir().expect("folder");
        let theirs = r#"{"model":"opus","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"mine"}]}],"Stop":[{"hooks":[{"type":"command","command":"stop"}]}]}}"#;
        let (settled, note) = settle_with(
            launch(&["--settings", theirs, "--verbose"]),
            folder.path(),
            Path::new(BINARY),
        );
        assert!(note.is_none());
        let (rest, value) = settled_settings(&settled);
        assert_eq!(rest, words(&["--verbose", "--session-id", "abc"]));
        assert_eq!(
            settled.last(),
            Some(&value.to_string()),
            "dux's arguments stay last"
        );
        assert_eq!(value["model"], "opus");
        let start = groups(&value, "SessionStart");
        assert_eq!(start.len(), 2);
        assert_eq!(start[0]["hooks"][0]["command"], "mine");
        assert_eq!(start[1], ours()["hooks"]["SessionStart"][0]);
        assert_eq!(groups(&value, "UserPromptSubmit").len(), 1);
        assert_eq!(groups(&value, "Stop").len(), 1);
    }

    #[test]
    fn the_persons_settings_file_is_read_from_the_agents_folder() {
        let folder = tempfile::tempdir().expect("folder");
        std::fs::create_dir(folder.path().join("conf")).expect("dir");
        std::fs::write(folder.path().join("conf/s.json"), r#"{"model":"file"}"#).expect("write");
        let (settled, note) = settle_with(
            launch(&[
                "--settings",
                r#"{"model":"ignored"}"#,
                "--settings=conf/s.json",
            ]),
            folder.path(),
            Path::new(BINARY),
        );
        assert!(note.is_none());
        let (rest, value) = settled_settings(&settled);
        assert_eq!(rest, words(&["--session-id", "abc"]));
        assert_eq!(
            value["model"], "file",
            "Claude keeps the last --settings, so dux does"
        );
        assert_eq!(
            groups(&value, "SessionStart"),
            groups(&ours(), "SessionStart")
        );
    }

    #[test]
    fn settings_dux_cannot_read_pass_untouched_without_its_hooks_and_say_why() {
        let folder = tempfile::tempdir().expect("folder");
        for theirs in [
            "missing.json",
            "{ not json",
            r#"{"hooks":{"SessionStart":{}}}"#,
            "[1]",
        ] {
            let (settled, note) = settle_with(
                launch(&["--settings", theirs]),
                folder.path(),
                Path::new(BINARY),
            );
            assert_eq!(
                settled,
                words(&["--settings", theirs, "--session-id", "abc"])
            );
            assert!(note.is_some(), "{theirs} is said");
        }
        let (_, note) = settle_with(
            launch(&["--settings", "missing.json"]),
            folder.path(),
            Path::new(BINARY),
        );
        assert!(note.expect("a reason").to_string().contains("missing.json"));
    }

    #[test]
    fn the_persons_conversation_choosing_arguments_are_found_in_every_form() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            untracking_arg(&args(&["--model", "x", "--resume=abc"])),
            Some(super::super::UntrackingArg {
                arg: "--resume=abc".to_string(),
                effect: super::super::UntrackingEffect::ChoosesConversation
            })
        );
        assert_eq!(
            untracking_arg(&args(&["-dp"])),
            Some(super::super::UntrackingArg {
                arg: "-dp".to_string(),
                effect: super::super::UntrackingEffect::RunsWithoutScreen
            })
        );
        assert_eq!(
            untracking_arg(&args(&["--model", "opus", "--settings", "s"])),
            None
        );
        assert_eq!(untracking_arg(&args(&["--print-config"])), None);
    }

    #[test]
    fn the_in_use_sentence_is_told_apart_from_a_missing_conversation() {
        let lines = |text: &str| vec![text.to_string()];
        assert!(chosen_id_taken(&lines(
            "Error: Session ID bb9c6591-ae2f-450d-9004-873c512a900a is already in use."
        )));
        assert!(!chosen_id_taken(&lines(
            "No conversation found with session ID: e9299973-83a6-42d5-987b-52e52e5afd0d"
        )));
        assert_eq!(
            KnownCli::Claude.missing_wording(&lines(
                "No conversation found with session ID: e9299973-83a6-42d5-987b-52e52e5afd0d"
            )),
            MissingWording::Gone
        );
        assert_eq!(
            KnownCli::Claude.missing_wording(&lines(
                "That session is running in the background (c4449b8f). Run `claude attach c4449b8f` to open it"
            )),
            MissingWording::OpenElsewhere
        );
    }
}
