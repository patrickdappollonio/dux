//! How dux starts and follows Claude conversations.
//!
//! dux chooses a new conversation's id and passes it with `--session-id`, and
//! reopens one with `--resume`. Each launch also gets `--plugin-dir` with a
//! folder of dux's beside the report launcher, holding two hooks,
//! `SessionStart` and `UserPromptSubmit`, that run the launcher, which runs
//! `dux report-conversation claude`. The helper answers with a
//! `terminalSequence`: Claude writes it to the tab's terminal itself, as an
//! icon name holding a line signed with the launch's secret that names Claude's
//! own process. A hook has no terminal of its own. A background copy of the
//! conversation (`/fork`, `/background`) writes into its own terminal; when
//! `claude attach` shows it in a tab, its line reaches that tab, and dux refuses
//! it because the process it names is not in the tab's session. So only the
//! tab's own Claude changes the tab's record. Claude ignores the
//! `terminalSequence` of an `async` hook, so dux's hooks are synchronous.
//!
//! `--plugin-dir` adds to the person's own plugins and settings, which dux
//! passes as they wrote them. Claude keeps the folder's path, not its
//! content, for a background copy, which loads it again at each of its starts,
//! so the folder's path and text are the same for every version and install
//! and dux never removes it: a copy that runs later, inside dux or not, still
//! finds it, and outside dux its hooks end quietly.
//!
//! Managed settings that turn on `disableSideloadFlags` make Claude refuse to
//! start with `--plugin-dir`. When none of the person's own arguments is one
//! that setting refuses, the tab starts the same conversation again without
//! the folder, and this dux leaves it out of Claude's launches from then on.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::launcher::{LauncherRefused, ReporterFile};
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

/// The option that loads a plugin from a folder for one launch.
const PLUGIN_DIR_OPTION: &str = "--plugin-dir";

/// The options that load something from outside Claude's own settings, which
/// an organisation's managed settings refuse at start-up with
/// `disableSideloadFlags`.
const SIDELOAD_OPTIONS: &[&str] = &[
    PLUGIN_DIR_OPTION,
    "--plugin-url",
    "--agents",
    "--mcp-config",
];

/// What Claude says when the managed settings refuse one of
/// [`SIDELOAD_OPTIONS`], after the option's name.
const SIDELOAD_REFUSED: &str = "managed settings (disableSideloadFlags)";

/// The plugin folder's name inside the reporters folder.
const PLUGIN_FOLDER: &str = "claude";

/// The plugin's manifest, where Claude looks for it in the folder.
const PLUGIN_MANIFEST: ReporterFile<'static> = ReporterFile {
    path: ".claude-plugin/plugin.json",
    text: b"{\"name\":\"dux\",\"version\":\"1.0.0\",\"description\":\"Tells dux which conversation its tab shows.\"}\n",
    mode: crate::file_modes::PRIVATE_FILE_MODE,
};

/// Where Claude looks for a plugin's hooks in its folder.
const PLUGIN_HOOKS_PATH: &str = "hooks/hooks.json";

/// The update switch: Claude does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("DISABLE_AUTOUPDATER", "1");

/// How long Claude waits for dux's hook, in seconds.
const HOOK_TIMEOUT_SECONDS: u64 = 5;

/// The hook events dux adds a hook to.
const HOOK_EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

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

/// dux's arguments for a new conversation; its `--plugin-dir` joins on the
/// launch worker, in [`settle_args`].
pub(super) fn create_args(id: Option<&ConversationId>) -> Vec<String> {
    id.map_or_default(|id| vec!["--session-id".to_string(), id.to_string()])
}

/// dux's arguments to reopen `id`; its `--plugin-dir` joins on the launch worker.
pub(super) fn reopen_args(id: &ConversationId) -> Vec<String> {
    vec!["--resume".to_string(), id.to_string()]
}

/// dux's arguments after the provider's own "continue": none here, and its
/// `--plugin-dir` joins on the launch worker, so the first message names the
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

/// The plugin's hooks, each running the launcher at `launcher`: `exec` keeps
/// Claude the helper's parent when Claude runs the hook through a shell.
fn plugin_hooks(launcher: &Path) -> String {
    let launcher = shell_quoted(&launcher.to_string_lossy());
    let command = format!(
        "[ -x {launcher} ] || exit 0; exec {launcher} {}",
        KnownCli::Claude.as_str()
    );
    let group = serde_json::json!({
        "hooks": [{ "type": "command", "command": command, "timeout": HOOK_TIMEOUT_SECONDS }]
    });
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS
        .iter()
        .map(|event| (event.to_string(), Value::Array(vec![group.clone()])))
        .collect();
    let mut text =
        serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).unwrap_or_default();
    text.push('\n');
    text
}

/// `text` as one single-quoted shell word.
fn shell_quoted(text: &str) -> String {
    // quote-ok: a shell word written into a hook command, not a sentence a surface shows.
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The plugin folder for the person whose home is `home`, with the launcher
/// its hooks run, each written first when it is missing or different.
///
/// # Errors
///
/// Why dux does not use the launcher or the folder.
pub(crate) fn ensure_plugin(home: &Path) -> Result<PathBuf, LauncherRefused> {
    let launcher = super::launcher::ensure_launcher(home)?;
    let hooks = plugin_hooks(&launcher);
    super::launcher::ensure_reporter_folder(
        home,
        PLUGIN_FOLDER,
        &[
            PLUGIN_MANIFEST,
            ReporterFile {
                path: PLUGIN_HOOKS_PATH,
                text: hooks.as_bytes(),
                mode: crate::file_modes::PRIVATE_FILE_MODE,
            },
        ],
    )
}

/// Whether this process has said in `dux.log` that Claude starts without
/// dux's hooks.
static SAID_UNUSABLE: AtomicBool = AtomicBool::new(false);

/// [`ensure_plugin`] in the launches' home; the first time it cannot be used,
/// `dux.log` says why.
fn plugin_for_user() -> Option<PathBuf> {
    let found = super::launcher::launch_home()
        .ok_or_else(|| "this user has no home folder".to_string())
        .and_then(|home| {
            ensure_plugin(&home)
                .map_err(|refused| format!("{refused}; remove it so dux can write it again"))
        });
    found
        .inspect_err(|why| {
            if !SAID_UNUSABLE.swap(true, Ordering::Relaxed) {
                crate::logger::warn(&format!(
                    "Claude starts without dux's hooks, so its tabs do not follow a switch of \
                     conversation: {why}."
                ));
            }
        })
        .ok()
}

/// Whether this dux leaves its plugin folder out of Claude's launches, because
/// the organisation's managed settings refuse `--plugin-dir`.
static LEAVES_PLUGIN_OUT: AtomicBool = AtomicBool::new(false);

/// Whether a launch with the arguments `args` starts again without dux's
/// plugin folder when Claude refuses it: none of `args` is one the managed
/// settings refuse, and this dux still passes the folder.
pub(super) fn may_leave_out_plugin(args: &[String]) -> bool {
    !LEAVES_PLUGIN_OUT.load(Ordering::Relaxed)
        && super::first_listed_arg(args, SIDELOAD_OPTIONS, &[]).is_none()
}

/// Whether the run's last lines say that the managed settings refused an
/// option such as `--plugin-dir`, read joined and without spaces as
/// [`chosen_id_taken`] reads them.
pub(super) fn sideload_refused(excerpt: &[String]) -> bool {
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    squeezed(&excerpt.concat()).contains(&squeezed(SIDELOAD_REFUSED))
}

/// Leave dux's plugin folder out of Claude's launches while this dux runs;
/// the first time, `dux.log` says so.
pub(super) fn leave_out_plugin() {
    if !LEAVES_PLUGIN_OUT.swap(true, Ordering::Relaxed) {
        crate::logger::warn(
            "Claude starts without dux's hooks while this dux runs, so its tabs do not follow a \
             switch of conversation: the organisation's managed settings turn on \
             disableSideloadFlags, which refuses --plugin-dir.",
        );
    }
}

/// dux's arguments `args` with its `--plugin-dir` last, or unchanged when the plugin folder
/// cannot be used or this dux leaves it out; it may write the folder, so it
/// runs on the launch worker.
pub(super) fn settle_args(mut args: Vec<String>) -> Vec<String> {
    if LEAVES_PLUGIN_OUT.load(Ordering::Relaxed) {
        return args;
    }
    if let Some(folder) = plugin_for_user() {
        args.extend([
            PLUGIN_DIR_OPTION.to_string(),
            folder.to_string_lossy().into_owned(),
        ]);
    }
    args
}

#[cfg(test)]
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

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    /// Run `command` as Claude runs a hook's, through a shell, with
    /// `DUX_REPORT_BIN` set to `dux`; answers its exit success and everything
    /// it printed.
    fn run_hook(command: &str, dux: Option<&Path>) -> (bool, String) {
        let mut run = std::process::Command::new("sh");
        run.args(["-c", command])
            .stdin(std::process::Stdio::null())
            .env_remove(super::super::report::BIN_VARIABLE);
        if let Some(dux) = dux {
            run.env(super::super::report::BIN_VARIABLE, dux);
        }
        let child = run
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run the hook");
        let output = child.wait_with_output().expect("the hook ends");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), printed)
    }

    /// A home with the plugin written, and a dux there that prints its parent
    /// and its arguments.
    fn plugin_home() -> (tempfile::TempDir, PathBuf, Value) {
        let home = tempfile::tempdir().expect("home");
        let folder = ensure_plugin(home.path()).expect("the plugin");
        let dux = home.path().join("dux");
        crate::conversation::test_scripts::write(&dux, "echo \"$PPID $*\"\n");
        let hooks = serde_json::from_slice(
            &std::fs::read(folder.join(PLUGIN_HOOKS_PATH)).expect("the hooks"),
        )
        .expect("JSON");
        (home, dux, hooks)
    }

    fn hook_of<'a>(hooks: &'a Value, event: &str) -> &'a Value {
        let groups = hooks["hooks"][event].as_array().expect("a list");
        assert_eq!(groups.len(), 1, "{event}");
        &groups[0]["hooks"][0]
    }

    #[test]
    fn the_plugin_beside_the_launcher_holds_a_synchronous_hook_for_each_followed_event() {
        use std::os::unix::fs::PermissionsExt as _;
        let (home, dux, hooks) = plugin_home();
        let folder = super::super::launcher::reporters_dir(home.path()).join(PLUGIN_FOLDER);
        let manifest: Value = serde_json::from_slice(
            &std::fs::read(folder.join(PLUGIN_MANIFEST.path)).expect("the manifest"),
        )
        .expect("JSON");
        assert_eq!(manifest["name"], "dux");
        assert_eq!(
            hooks["hooks"].as_object().expect("events").len(),
            HOOK_EVENTS.len()
        );
        for event in HOOK_EVENTS {
            let hook = hook_of(&hooks, event);
            assert_eq!(hook["timeout"], 5);
            assert!(
                hook.get("async").is_none(),
                "Claude ignores an async answer"
            );
            let (ran, printed) = run_hook(hook["command"].as_str().expect("a command"), Some(&dux));
            assert!(ran, "{printed}");
            assert_eq!(
                printed,
                format!("{} report-conversation claude\n", std::process::id()),
                "the helper's parent is the process that ran the hook's shell, as Claude does"
            );
        }
        let mode = std::fs::metadata(folder.join(PLUGIN_HOOKS_PATH))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_hook_outside_dux_or_whose_launcher_is_gone_ends_quietly() {
        let (home, dux, hooks) = plugin_home();
        let command = hook_of(&hooks, "SessionStart")["command"]
            .as_str()
            .expect("a command")
            .to_string();
        let (ran, printed) = run_hook(&command, None);
        assert!(ran, "outside dux");
        assert_eq!(printed, "", "outside dux");
        std::fs::remove_file(super::super::launcher::launcher_path(home.path()))
            .expect("remove the launcher");
        let (ran, printed) = run_hook(&command, Some(&dux));
        assert!(ran);
        assert_eq!(printed, "");
    }

    #[test]
    fn the_plugin_names_no_version_and_only_the_launchers_path() {
        let home = tempfile::tempdir().expect("home");
        let folder = ensure_plugin(home.path()).expect("the plugin");
        let text = std::fs::read_to_string(folder.join(PLUGIN_HOOKS_PATH)).expect("the hooks");
        assert_eq!(
            text,
            plugin_hooks(&super::super::launcher::launcher_path(home.path()))
        );
        assert!(!text.contains(env!("CARGO_PKG_VERSION")));
        let manifest = std::str::from_utf8(PLUGIN_MANIFEST.text).expect("text");
        assert!(!manifest.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn a_launch_in_a_test_process_that_chose_no_home_writes_nothing() {
        let args = words(&["--model", "opus"]);
        assert_eq!(settle_args(args.clone()), args);
    }

    #[test]
    fn only_the_managed_settings_refusal_of_a_sideload_option_counts_and_only_without_the_persons_own()
     {
        assert!(sideload_refused(&words(&[
            "Error: --plugin-dir is disabled by your organization's managed",
            "settings (disableSideloadFlags)"
        ])));
        assert!(!sideload_refused(&words(&[
            "Command-sourced plugins are disabled by your organization's managed settings \
             (disableCommandPluginSources / allowManagedHooksOnly)."
        ])));
        assert!(may_leave_out_plugin(&words(&["--model", "opus"])));
        for theirs in [
            &["--agents", "{}"][..],
            &["--plugin-dir=~/mine"],
            &["--plugin-url", "https://example.com/p.zip"],
            &["--mcp-config", "mcp.json"],
        ] {
            assert!(!may_leave_out_plugin(&words(theirs)), "{theirs:?}");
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
