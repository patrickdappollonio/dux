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
//! reading their file is allowed. Their JSON stays JSON on the command line,
//! where they put it; their file is merged into a launch file of dux's that
//! only its owner can read, because a file's settings can hold keys that other
//! users of the machine must not see on a command line.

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

/// What Claude says when a new conversation's id already has a transcript,
/// around the id.
const ID_TAKEN: (&str, &str) = ("Session ID ", " is already in use");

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

/// dux's arguments for a new conversation; its `--settings` join on the launch
/// worker, in [`settle_args`].
pub(super) fn create_args(id: Option<&ConversationId>) -> Vec<String> {
    id.map_or_default(|id| vec!["--session-id".to_string(), id.to_string()])
}

/// dux's arguments to reopen `id`; its `--settings` join on the launch worker.
pub(super) fn reopen_args(id: &ConversationId) -> Vec<String> {
    vec!["--resume".to_string(), id.to_string()]
}

/// dux's arguments after the provider's own "continue": none here, and its
/// `--settings` join on the launch worker, so the first message names the
/// conversation it continued.
pub(super) fn continue_args() -> Vec<String> {
    Vec::new()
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

/// Whether the run's last lines say that `id`, the id dux chose for a new
/// conversation, already has one. The lines are read joined and without
/// spaces, so a sentence the terminal wrapped still counts.
pub(super) fn chosen_id_taken(id: &ConversationId, excerpt: &[String]) -> bool {
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    let sentence = squeezed(&format!("{}{id}{}", ID_TAKEN.0, ID_TAKEN.1));
    squeezed(&excerpt.concat()).contains(&sentence)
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

/// dux's settings: one hook group per followed event, running `binary`.
fn dux_settings(binary: &Path) -> Value {
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS
        .iter()
        .map(|event| (event.to_string(), Value::Array(vec![hook_group(binary)])))
        .collect();
    serde_json::json!({ "hooks": hooks })
}

/// The hook group that runs the helper at `binary`. The hook ends quietly
/// when `binary` is gone, as when an update removed the dux that started the
/// launch, rather than fail in front of the person; `exec` keeps the helper's
/// parent Claude's own process.
fn hook_group(binary: &Path) -> Value {
    let binary = shell_quoted(&binary.to_string_lossy());
    let command = format!(
        "[ -x {binary} ] || exit 0; exec {binary} {} {}",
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

/// The person's own `--settings` value that dux could not add its hooks to,
/// and why.
#[derive(Debug)]
pub(crate) struct SettingsUnread {
    /// Their value, as written.
    pub(crate) value: String,
    /// Why, for `dux.log`.
    pub(crate) why: String,
}

/// The launch's arguments, `args`, with dux's `--settings` last: dux's hooks
/// running `binary`, merged into the person's own, because Claude keeps only
/// the last `--settings`. Their value is JSON or a file, a relative one read
/// from `folder`; merged with a file, the result is written to
/// `private_file`, so nothing of theirs reaches the command line. When theirs
/// cannot be read, theirs stay as they are and dux's hooks are left out. With
/// no `binary`, the arguments stay as they are.
pub(super) fn settle_args(
    args: Vec<String>,
    folder: &Path,
    binary: Option<&Path>,
    private_file: Option<&Path>,
) -> (Vec<String>, Option<SettingsUnread>) {
    match binary {
        Some(binary) => settle_with(args, folder, binary, private_file),
        None => (args, None),
    }
}

/// [`settle_args`] for dux's hooks running `binary`.
fn settle_with(
    mut args: Vec<String>,
    folder: &Path,
    binary: &Path,
    private_file: Option<&Path>,
) -> (Vec<String>, Option<SettingsUnread>) {
    if let Err(why) = runnable(binary) {
        crate::logger::warn(&format!(
            "Claude starts without dux's hooks, so its tab does not follow a switch of \
             conversation: {why}"
        ));
        return (args, None);
    }
    let ours = dux_settings(binary);
    let (rest, theirs) = take_settings(&args);
    let Some(theirs) = theirs else {
        args.extend([SETTINGS_OPTION.to_string(), ours.to_string()]);
        return (args, None);
    };
    match settings_value(&theirs, folder, &ours, private_file) {
        Ok(value) => {
            let mut settled = rest;
            settled.extend([SETTINGS_OPTION.to_string(), value]);
            (settled, None)
        }
        Err(why) => (args, Some(SettingsUnread { value: theirs, why })),
    }
}

/// Why the dux at `binary` cannot run, when it cannot.
fn runnable(binary: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = std::fs::metadata(binary)
        .map_err(|err| format!("this dux, {}, cannot be found: {err}", binary.display()))?;
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
        Ok(())
    } else {
        Err(format!("this dux, {}, is not a program", binary.display()))
    }
}

/// The one `--settings` value Claude gets: the person's own `theirs` with
/// `ours` merged in. Merged JSON stays JSON, where the person put theirs; a
/// merged file goes to `private_file`, which Claude gets in its place.
fn settings_value(
    theirs: &str,
    folder: &Path,
    ours: &Value,
    private_file: Option<&Path>,
) -> Result<String, String> {
    if is_json(theirs) {
        let value = serde_json::from_str(theirs)
            .map_err(|err| format!("they are not JSON dux reads: {err}"))?;
        return Ok(merged(value, ours)?.to_string());
    }
    let private_file = private_file
        .ok_or_else(|| "dux has no folder of its own to keep the merged settings in".to_string())?;
    let value = merged(read_settings_file(&folder.join(theirs))?, ours)?;
    super::launch_files::write_private(private_file, value.to_string().as_bytes()).map_err(
        |err| {
            format!(
                "dux could not write the merged settings to {}: {err}",
                private_file.display()
            )
        },
    )?;
    Ok(private_file.to_string_lossy().into_owned())
}

/// Whether a `--settings` value is JSON rather than a file's path.
fn is_json(value: &str) -> bool {
    value.trim_start().starts_with('{')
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

/// The person's settings file at `path`. It is opened without waiting, so a
/// path that is not a regular file, such as a pipe, is refused rather than
/// holding the launch.
fn read_settings_file(path: &Path) -> Result<Value, String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let unread = |err: std::io::Error| format!("{} could not be read: {err}", path.display());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)
        .map_err(unread)?;
    if !file.metadata().map_err(unread)?.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut text = String::new();
    file.take(SETTINGS_FILE_LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(unread)?;
    if u64::try_from(text.len()).unwrap_or(u64::MAX) > SETTINGS_FILE_LIMIT {
        return Err(format!("{} is larger than dux reads", path.display()));
    }
    serde_json::from_str(&text).map_err(|err| format!("they are not JSON dux reads: {err}"))
}

/// `theirs` with the hook groups of `ours` appended to theirs, event by event.
fn merged(mut theirs: Value, ours: &Value) -> Result<Value, String> {
    let not_table = |what: &str| format!("their {what} is not a JSON object");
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
            .ok_or_else(|| format!("their {event} hooks are not a JSON list"))?;
        list.extend(groups.as_array().into_iter().flatten().cloned());
    }
    Ok(theirs)
}

#[cfg(test)]
#[path = "claude_launch_tests.rs"]
mod launch_tests;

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

    fn groups<'a>(settings: &'a Value, event: &str) -> &'a Vec<Value> {
        settings["hooks"][event].as_array().expect("a list")
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    /// An agent's folder, a dux whose path needs quoting, and the private
    /// file a launch may keep.
    struct Fixture {
        dir: tempfile::TempDir,
        binary: std::path::PathBuf,
        private_file: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("dir");
            std::fs::create_dir_all(dir.path().join("agent")).expect("agent folder");
            std::fs::create_dir_all(dir.path().join("dux's")).expect("dux folder");
            let binary = dir.path().join("dux's").join("dux");
            crate::conversation::test_scripts::write(&binary, "echo \"helper $*\"\n");
            let private_file = dir
                .path()
                .join("dux-home")
                .join("launch-files")
                .join("claude-1-1.json");
            Self {
                dir,
                binary,
                private_file,
            }
        }

        fn folder(&self) -> std::path::PathBuf {
            self.dir.path().join("agent")
        }

        fn ours(&self) -> Value {
            dux_settings(&self.binary)
        }

        fn settle(&self, args: Vec<String>) -> (Vec<String>, Option<SettingsUnread>) {
            settle_with(args, &self.folder(), &self.binary, Some(&self.private_file))
        }
    }

    /// A launch's arguments: the person's `theirs`, then dux's create line.
    fn launch(theirs: &[&str]) -> Vec<String> {
        let mut args = words(theirs);
        args.extend(words(&["--session-id", "abc"]));
        args
    }

    /// The one `--settings` value of settled `args`, and the arguments around it.
    fn settled_settings(args: &[String]) -> (Vec<String>, Value) {
        let (rest, value) = take_settings(args);
        let value = value.expect("one --settings");
        (rest, serde_json::from_str(&value).expect("JSON"))
    }

    /// Run `command` as Claude runs a hook's, with `input` on its stdin;
    /// answers its exit success and everything it printed.
    fn run_hook(command: &str, input: &str) -> (bool, String) {
        use std::io::Write as _;
        let mut child = std::process::Command::new("sh")
            .args(["-c", command])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run the hook");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write the input");
        let output = child.wait_with_output().expect("the hook ends");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), printed)
    }

    #[test]
    fn dux_settings_hold_a_synchronous_hook_for_each_followed_event() {
        let fixture = Fixture::new();
        let settings = fixture.ours();
        for event in HOOK_EVENTS {
            let hook = &groups(&settings, event)[0]["hooks"][0];
            let command = hook["command"].as_str().expect("a command");
            assert_eq!(
                run_hook(command, "{}"),
                (true, "helper report-conversation claude\n".to_string())
            );
            assert_eq!(hook["timeout"], 5);
            assert!(
                hook.get("async").is_none(),
                "Claude ignores an async answer"
            );
        }
    }

    #[test]
    fn a_hook_whose_dux_is_gone_ends_quietly() {
        let fixture = Fixture::new();
        let settings = fixture.ours();
        let command = groups(&settings, "SessionStart")[0]["hooks"][0]["command"]
            .as_str()
            .expect("a command")
            .to_string();
        std::fs::remove_file(&fixture.binary).expect("remove dux");
        assert_eq!(run_hook(&command, "{}"), (true, String::new()));
    }

    #[test]
    fn a_launch_whose_dux_is_gone_leaves_its_hooks_out() {
        let fixture = Fixture::new();
        std::fs::remove_file(&fixture.binary).expect("remove dux");
        let args = launch(&["--model", "opus"]);
        let (settled, note) = fixture.settle(args.clone());
        assert_eq!(settled, args);
        assert!(note.is_none(), "nothing of the person's to fix");
    }

    #[test]
    fn without_settings_of_the_persons_own_duxs_come_last() {
        let fixture = Fixture::new();
        let (settled, note) = fixture.settle(launch(&["--model", "opus"]));
        let mut expected = launch(&["--model", "opus"]);
        expected.extend([SETTINGS_OPTION.to_string(), fixture.ours().to_string()]);
        assert_eq!(settled, expected);
        assert!(note.is_none());
    }

    #[test]
    fn the_persons_json_settings_keep_their_own_hooks_beside_duxs() {
        let fixture = Fixture::new();
        let theirs = r#"{"model":"opus","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"mine"}]}],"Stop":[{"hooks":[{"type":"command","command":"stop"}]}]}}"#;
        let (settled, note) = fixture.settle(launch(&["--settings", theirs, "--verbose"]));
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
        assert_eq!(start[1], fixture.ours()["hooks"]["SessionStart"][0]);
        assert_eq!(groups(&value, "UserPromptSubmit").len(), 1);
        assert_eq!(groups(&value, "Stop").len(), 1);
        assert!(!fixture.private_file.exists(), "JSON needs no file");
    }

    #[test]
    fn the_persons_settings_file_is_merged_into_a_file_only_its_owner_reads() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.folder().join("conf")).expect("dir");
        std::fs::write(
            fixture.folder().join("conf/s.json"),
            r#"{"model":"file","env":{"API_KEY":"sk-secret-1234"}}"#,
        )
        .expect("write");
        let (settled, note) = fixture.settle(launch(&[
            "--settings",
            r#"{"model":"ignored"}"#,
            "--settings=conf/s.json",
        ]));
        assert!(note.is_none(), "{note:?}");
        let (rest, value) = take_settings(&settled);
        assert_eq!(rest, words(&["--session-id", "abc"]));
        assert_eq!(
            value.as_deref(),
            Some(fixture.private_file.to_str().expect("a path")),
            "Claude gets dux's file"
        );
        assert!(
            settled.iter().all(|word| !word.contains("sk-secret")),
            "nothing of theirs is on the command line: {settled:?}"
        );
        let merged: Value =
            serde_json::from_slice(&std::fs::read(&fixture.private_file).expect("the merged file"))
                .expect("JSON");
        assert_eq!(
            merged["model"], "file",
            "Claude keeps the last --settings, so dux does"
        );
        assert_eq!(merged["env"]["API_KEY"], "sk-secret-1234");
        assert_eq!(
            groups(&merged, "SessionStart"),
            groups(&fixture.ours(), "SessionStart")
        );
        let mode = std::fs::metadata(&fixture.private_file)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_settings_file_with_nowhere_private_to_merge_into_passes_untouched() {
        let fixture = Fixture::new();
        std::fs::write(fixture.folder().join("s.json"), "{}").expect("write");
        let args = launch(&["--settings", "s.json"]);
        let (settled, note) = settle_with(args.clone(), &fixture.folder(), &fixture.binary, None);
        assert_eq!(settled, args);
        assert_eq!(note.expect("said").value, "s.json");
    }

    #[test]
    fn settings_dux_cannot_read_pass_untouched_without_its_hooks_and_say_why() {
        let fixture = Fixture::new();
        for theirs in [
            "missing.json",
            "{ not json",
            r#"{"hooks":{"SessionStart":{}}}"#,
            "[1]",
        ] {
            let (settled, note) = fixture.settle(launch(&["--settings", theirs]));
            assert_eq!(
                settled,
                words(&["--settings", theirs, "--session-id", "abc"])
            );
            let note = note.expect("said");
            assert_eq!(note.value, theirs);
        }
        let (_, note) = fixture.settle(launch(&["--settings", "missing.json"]));
        assert!(note.expect("a reason").why.contains("missing.json"));
    }

    #[test]
    fn a_settings_path_that_is_not_a_regular_file_never_holds_the_launch() {
        let fixture = Fixture::new();
        let fifo = fixture.folder().join("fifo");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .expect("a fifo");
        std::fs::create_dir(fixture.folder().join("dir")).expect("a folder");
        for theirs in ["fifo", "dir"] {
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let args = launch(&["--settings", theirs]);
            let folder = fixture.folder();
            let binary = fixture.binary.clone();
            let private_file = fixture.private_file.clone();
            std::thread::spawn(move || {
                let _ = done_tx.send(settle_with(args, &folder, &binary, Some(&private_file)));
            });
            let (settled, note) = done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("{theirs} held the launch"));
            assert_eq!(
                settled,
                words(&["--settings", theirs, "--session-id", "abc"])
            );
            assert!(note.is_some(), "{theirs} is said");
        }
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
    fn only_claudes_sentence_about_the_chosen_id_says_it_is_taken() {
        let id = "bb9c6591-ae2f-450d-9004-873c512a900a";
        let taken =
            |list: &[&str]| chosen_id_taken(&ConversationId::parse(id).expect("id"), &words(list));
        assert!(taken(&[&format!(
            "Error: Session ID {id} is already in use."
        )]));
        assert!(
            taken(&[
                "Error: Session ID bb9c6591-ae2f-450d-9004-87",
                "3c512a900a is already in use."
            ]),
            "a line the terminal wrapped"
        );
        assert!(
            !taken(&["Error: port 8080 is already in use"]),
            "another program's words"
        );
        assert!(
            !taken(&["Error: Session ID 0d7c1c8e-49a5-4a0e-9e1f-7fd1b25d4c11 is already in use."]),
            "another id"
        );
    }

    #[test]
    fn the_in_use_sentence_is_told_apart_from_a_missing_conversation() {
        let lines = |text: &str| vec![text.to_string()];
        let id = ConversationId::parse("e9299973-83a6-42d5-987b-52e52e5afd0d").expect("id");
        assert!(!chosen_id_taken(
            &id,
            &lines("No conversation found with session ID: e9299973-83a6-42d5-987b-52e52e5afd0d")
        ));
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
