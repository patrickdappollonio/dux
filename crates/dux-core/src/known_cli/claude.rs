//! How dux starts and follows Claude conversations.
//!
//! dux chooses a new conversation's id for `--session-id` and reopens with
//! `--resume`. Each launch also gets `--plugin-dir`: a folder of dux's with
//! `SessionStart` and `UserPromptSubmit` hooks that run the report launcher. The
//! helper answers with a `terminalSequence`, which Claude writes to the tab's
//! terminal as an icon name holding a line signed with the launch's secret that
//! names Claude's own process. A hook has no terminal of its own, and Claude
//! ignores the `terminalSequence` of an `async` hook, so the hooks are synchronous.
//! `--plugin-dir` adds to the person's own plugins and settings, which dux passes as
//! they wrote them.
//!
//! A background copy of a conversation (`/fork`, `/background`) writes into its
//! own terminal. When `claude attach` shows it in a tab, dux refuses its line
//! because the process it names is not in the tab's session, so only the tab's
//! own Claude changes the tab's record.
//!
//! Claude keeps the plugin folder's path, not its content, for a background copy
//! and loads it at each of the copy's starts. So the folder's path and text are
//! the same for every version and install, and dux never removes it; outside dux
//! its hooks end quietly.
//!
//! Managed settings with `disableSideloadFlags` make Claude refuse `--plugin-dir`.
//! When none of the person's arguments is an option that setting refuses, this dux
//! leaves the folder out of Claude's launches from then on, as it does when it
//! cannot write the folder. Without the hooks dux cannot tell which conversation a
//! tab shows, so Claude then runs as a provider dux does not track: the tab starts
//! again, a new conversation for a run that started one, else continuing the
//! folder's latest through `resume_args`.

use std::path::Path;

use serde_json::Value;

use super::KnownCli;
use super::interface::{
    AskedAs, Cli, Conversations, FromBefore, OwnBlock, ShippedProvider, UpdateSwitch,
};
use super::plugin_folder::{PLUGIN_DIR_OPTION, PluginFolder, Refusal, WithoutIt};
use crate::config::WebDragDropPaste;
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::launcher::ReporterFile;
use crate::conversation::{
    ArgNames, ConversationId, MissingWording, ReportEvent, UntrackingArg, Version,
};

/// What Claude says when a new conversation's id already has a transcript,
/// around the id.
const ID_TAKEN: (&str, &str) = ("Session ID ", " is already in use");

/// The options that load something from outside Claude's own settings, which
/// managed settings with `disableSideloadFlags` refuse at start-up.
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

/// The update switch: Claude does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("DISABLE_AUTOUPDATER", "1");

/// The person's arguments that choose which conversation Claude runs.
const CHOOSES_CONVERSATION: ArgNames = ArgNames {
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
const RUNS_WITHOUT_SCREEN: ArgNames = ArgNames {
    long: &["--bg", "--background", "--print"],
    short: &['p'],
};

/// The `terminalSequence` answer for `input`, signed as `claude_pid`; `None` for a
/// subagent's hook, an unfollowed event, an invalid id or a launch without a secret.
fn terminal_answer(
    input: &Value,
    env: &crate::conversation::helper::HelperEnv,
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
    let line = crate::conversation::report::signed_line(
        CLI,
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
    let env = crate::conversation::helper::HelperEnv {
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
        Claude.name()
    );
    super::plugin_folder::hooks_text(serde_json::json!({ "type": "command", "command": command }))
}

/// `text` as one single-quoted shell word.
fn shell_quoted(text: &str) -> String {
    // quote-ok: a shell word written into a hook command, not a sentence a surface shows.
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Claude's plugin folder, which managed settings with `disableSideloadFlags` can
/// make it refuse.
pub(super) static PLUGIN: PluginFolder = PluginFolder::new(
    PLUGIN_FOLDER,
    PLUGIN_MANIFEST,
    plugin_hooks,
    SIDELOAD_OPTIONS,
    "Claude",
    Refusal {
        says: SIDELOAD_REFUSED,
        why: sideload_refusal,
    },
    WithoutIt::Untracked(untracked_without_plugin),
);

/// Why Claude refuses the plugin folder.
fn sideload_refusal() -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("your organization's managed settings turn on ")
        .name("disableSideloadFlags")
        .text(", which refuses ")
        .name(PLUGIN_DIR_OPTION)
}

/// What Claude tabs do without the plugin folder: without its hooks dux cannot
/// tell which conversation a tab shows.
fn untracked_without_plugin() -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text(
            " and dux does not keep their conversations: a tab that resumes continues the \
             latest conversation in its folder with the provider's ",
        )
        .name("resume_args")
        .text(".")
}

/// Claude Code.
#[derive(Debug)]
pub(super) struct Claude;

/// Claude Code, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&Claude);

impl Cli for Claude {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn display_name(&self) -> &'static str {
        "Claude"
    }

    fn version_in(&self, words: &[&str], _asked_as: AskedAs) -> Option<Version> {
        match words {
            [version, rest @ ..] if rest.join(" ").starts_with("(Claude Code)") => {
                Version::parse(version)
            }
            _ => None,
        }
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["ANTHROPIC_*", "CLAUDE_*"]
    }

    fn conversation_marks(&self) -> &'static [&'static str] {
        &[
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_MESSAGING_TOKEN",
        ]
    }

    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch {
            args: &[],
            variable: Some(NO_UPDATE),
        }
    }

    fn shipped_provider(&self) -> Option<ShippedProvider> {
        Some(ShippedProvider {
            resume_args: Some(&["--continue"]),
            resume_wait_timeout_ms: None,
            install_hint: Some("curl -fsSL https://claude.ai/install.sh | bash"),
            // Measured: strips one quote pair then unescapes, so quoting
            // buys nothing and corrupts an apostrophe.
            web_dragdrop_paste: WebDragDropPaste::Bare,
            own_block: OwnBlock::UnsetFilledIn,
        })
    }

    fn follows_recreated_folder(&self) -> bool {
        true
    }

    fn plugin_folder(&self) -> Option<&'static PluginFolder> {
        Some(&PLUGIN)
    }

    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        crate::conversation::report::launch_variables(NO_UPDATE, secret)
    }

    /// A signed line naming Claude's own process, the hook's parent, which writes
    /// it to the tab's terminal.
    fn read_hook(&self, input: &Value, env: &HelperEnv) -> HelperAnswer {
        HelperAnswer {
            report: None,
            output: terminal_answer(input, env, std::os::unix::process::parent_id()),
        }
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }
}

impl Conversations for Claude {
    fn first_version(&self) -> Version {
        Version::new(&[2, 1, 348])
    }

    /// Its `--plugin-dir` joins on the launch worker, in
    /// [`PluginFolder::prepare_launch`], as it does for every start.
    fn create_args(&self, id: Option<&ConversationId>) -> Vec<String> {
        id.map_or_default(|id| vec!["--session-id".to_string(), id.to_string()])
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        vec!["--resume".to_string(), id.to_string()]
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        crate::conversation::first_untracking_arg(args, &CHOOSES_CONVERSATION, &RUNS_WITHOUT_SCREEN)
    }

    fn agent_from_before(&self) -> FromBefore {
        FromBefore::Continues
    }

    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[&["-c"]]
    }

    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[
            ("No conversation found", MissingWording::Gone),
            (
                "is running in the background",
                MissingWording::OpenElsewhere,
            ),
        ]
    }

    fn says_id_taken(&self, id: &ConversationId, last_lines: &[String]) -> bool {
        crate::conversation::excerpt_says(last_lines, &format!("{}{id}{}", ID_TAKEN.0, ID_TAKEN.1))
    }
}

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod tests {
    use super::super::plugin_folder::{HOOK_EVENTS, PLUGIN_HOOKS_PATH};
    use super::*;
    use crate::conversation::helper::HelperEnv;
    use crate::conversation::report::read_signed_line;
    use std::path::PathBuf;

    /// What a person sees of Claude that no other test reads.
    #[test]
    fn claudes_name_its_plain_continue_and_its_resume_command_are_as_shipped() {
        let id = ConversationId::parse("abc").expect("an id");
        assert_eq!(CLI.display_name(), "Claude");
        assert_eq!(CLI.plain_continue_args(), [["-c"]]);
        assert_eq!(CLI.resume_command_args(&id), ["--resume", "abc"]);
    }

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
        let report = read_signed_line(line.as_bytes(), SECRET, CLI)
            .expect("signed")
            .report;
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
        let answer = Claude.read_hook(&input("prompt"), &env());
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
            .env_remove(crate::conversation::report::BIN_VARIABLE);
        if let Some(dux) = dux {
            run.env(crate::conversation::report::BIN_VARIABLE, dux);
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
        let folder = PLUGIN.ensure(home.path()).expect("the plugin");
        crate::conversation::test_scripts::wait_until_runnable(
            &crate::conversation::launcher::launcher_path(home.path()),
        );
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
        let folder = crate::conversation::launcher::reporters_dir(home.path()).join(PLUGIN_FOLDER);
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
        std::fs::remove_file(crate::conversation::launcher::launcher_path(home.path()))
            .expect("remove the launcher");
        let (ran, printed) = run_hook(&command, Some(&dux));
        assert!(ran);
        assert_eq!(printed, "");
    }

    #[test]
    fn the_plugin_files_hold_the_same_text_for_every_version() {
        let home = tempfile::tempdir().expect("home");
        let folder = PLUGIN.ensure(home.path()).expect("the plugin");
        let launcher = crate::conversation::launcher::launcher_path(home.path());
        let hooks = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "command": "[ -x 'LAUNCHER' ] || exit 0; exec 'LAUNCHER' claude",
            "timeout": 5,
            "type": "command"
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "command": "[ -x 'LAUNCHER' ] || exit 0; exec 'LAUNCHER' claude",
            "timeout": 5,
            "type": "command"
          }
        ]
      }
    ]
  }
}
"#
        .replace("LAUNCHER", &launcher.to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(folder.join(PLUGIN_HOOKS_PATH)).expect("the hooks"),
            hooks
        );
        assert_eq!(
            std::fs::read_to_string(folder.join(".claude-plugin/plugin.json")).expect("manifest"),
            "{\"name\":\"dux\",\"version\":\"1.0.0\",\"description\":\"Tells dux which \
             conversation its tab shows.\"}\n"
        );
    }

    #[test]
    fn a_launch_in_a_test_process_that_chose_no_home_writes_nothing() {
        let args = words(&["--model", "opus"]);
        assert_eq!(PLUGIN.settle_args(args.clone()), (args, None));
    }

    #[test]
    fn only_the_managed_settings_refusal_of_a_sideload_option_counts_and_only_without_the_persons_own()
     {
        assert!(PLUGIN.refused(&words(&[
            "Error: --plugin-dir is disabled by your organization's managed",
            "settings (disableSideloadFlags)"
        ])));
        assert!(!PLUGIN.refused(&words(&[
            "Command-sourced plugins are disabled by your organization's managed settings \
             (disableCommandPluginSources / allowManagedHooksOnly)."
        ])));
        assert!(PLUGIN.may_leave_out(&words(&["--model", "opus"])));
        for theirs in [
            &["--agents", "{}"][..],
            &["--plugin-dir=~/mine"],
            &["--plugin-url", "https://example.com/p.zip"],
            &["--mcp-config", "mcp.json"],
        ] {
            assert!(!PLUGIN.may_leave_out(&words(theirs)), "{theirs:?}");
        }
    }

    #[test]
    fn the_persons_conversation_choosing_arguments_are_found_in_every_form() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            Claude.untracking_arg(&args(&["--model", "x", "--resume=abc"])),
            Some(crate::conversation::UntrackingArg {
                arg: "--resume=abc".to_string(),
                effect: crate::conversation::UntrackingEffect::ChoosesConversation
            })
        );
        assert_eq!(
            Claude.untracking_arg(&args(&["-dp"])),
            Some(crate::conversation::UntrackingArg {
                arg: "-dp".to_string(),
                effect: crate::conversation::UntrackingEffect::RunsWithoutScreen
            })
        );
        assert_eq!(
            Claude.untracking_arg(&args(&["--model", "opus", "--settings", "s"])),
            None
        );
        assert_eq!(Claude.untracking_arg(&args(&["--print-config"])), None);
    }

    #[test]
    fn only_claudes_sentence_about_the_chosen_id_says_it_is_taken() {
        let id = "bb9c6591-ae2f-450d-9004-873c512a900a";
        let taken = |list: &[&str]| {
            Claude.says_id_taken(&ConversationId::parse(id).expect("id"), &words(list))
        };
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
        assert!(!Claude.says_id_taken(
            &id,
            &lines("No conversation found with session ID: e9299973-83a6-42d5-987b-52e52e5afd0d")
        ));
        assert_eq!(
            CLI.missing_wording(&lines(
                "No conversation found with session ID: e9299973-83a6-42d5-987b-52e52e5afd0d"
            )),
            MissingWording::Gone
        );
        assert_eq!(
            CLI.missing_wording(&lines(
                "That session is running in the background (c4449b8f). Run `claude attach c4449b8f` to open it"
            )),
            MissingWording::OpenElsewhere
        );
        assert_eq!(
            CLI.missing_wording(&[
                "That session is running in the".to_string(),
                "background (c4449b8f).".to_string(),
            ]),
            MissingWording::OpenElsewhere,
            "a sentence wrapped on a narrow pane"
        );
    }
}
