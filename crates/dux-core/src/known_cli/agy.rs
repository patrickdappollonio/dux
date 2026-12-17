//! How dux starts and follows Antigravity (`agy`) conversations.
//!
//! agy chooses a new conversation's id itself, so a new tab starts plain and a used
//! one reopens with `--conversation`. Each launch gets one `--settings` value, last
//! on the command line, whose `title` is a command that runs dux's launcher in
//! `reporters/`, which runs `dux report-conversation agy`, or the person's own title
//! command when an update removed that dux: agy runs it with the state on screen as JSON at each redraw, in its own
//! environment, and the helper posts the conversation over the control socket. agy
//! keeps only the last `--settings`, whole, so dux merges the person's JSON
//! `--settings` into its value and hands the title command it replaces, theirs or
//! agy's settings file's, to the helper, which becomes it. A `--settings` naming a
//! file or text that is not a JSON object turns tracking off for the provider, so dux
//! never reads that file.
//!
//! A conversation that does not exist opens empty with a warning, so a reopen counts
//! as opened only once a report names the conversation dux asked for.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

use crate::worker::AgentLaunchRequest;

use super::KnownCli;
use super::interface::{
    AskedAs, Cli, Conversations, FromBefore, MissingReopen, ShippedProvider, UpdateSwitch,
};
use crate::config::WebDragDropPaste;
use crate::conversation::helper::{HelperAnswer, HelperEnv, HookReport};
use crate::conversation::report::{SocketEvent, TurnStatus};
use crate::conversation::{
    ConversationId, LaunchPreparation, MissingWording, UntrackingArg, Version,
};

/// The variable that carries the person's title command, which dux's takes the
/// place of, to the helper.
pub const TITLE_COMMAND_VARIABLE: &str = "DUX_REPORT_TITLE_COMMAND";

/// The option that reopens a conversation.
const CONVERSATION_OPTION: &str = "--conversation";

/// The option that gives settings for one launch, without its dashes.
const SETTINGS_OPTION: &str = "settings";

/// The settings key of the title command.
const TITLE_KEY: &str = "title";

/// The update switch: agy does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// agy's own settings file, under the launch's home folder; no other variable
/// moves it.
const SETTINGS_FILE: &str = ".gemini/antigravity-cli/settings.json";

/// The person's options that choose the conversation, without their dashes.
const CHOOSES_CONVERSATION: &[&str] = &["c", "continue", "r", "resume", "conversation"];

/// The person's options that run agy without a screen.
const RUNS_WITHOUT_SCREEN: &[&str] = &["p", "print", "prompt", "remote-agent"];

/// The person's options that send an opening prompt.
const OPENS_WITH_PROMPT: &[&str] = &["i", "prompt-interactive"];

/// The options that take a value as the next word, without their dashes.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "add-dir",
    "agent",
    "conversation",
    "r",
    "resume",
    "effort",
    "i",
    "prompt-interactive",
    "input-format",
    "json-schema",
    "log-file",
    "mode",
    "model",
    "output-format",
    "p",
    "print",
    "prompt",
    "print-timeout",
    "project",
    "settings",
];

/// agy's subcommands. Any other word that is not an option is an error.
const SUBCOMMANDS: &[&str] = &[
    "acp",
    "agent",
    "agents",
    "changelog",
    "conversations",
    "help",
    "install",
    "login",
    "logout",
    "mcp",
    "mic-serve",
    "models",
    "plugin",
    "plugins",
    "remote-control",
    "update",
    "usage",
];

/// One word of agy's arguments read as an option: its name without the one or two
/// dashes agy accepts, and its value after `=`; `None` for a word that is not one.
fn option(word: &str) -> Option<(&str, Option<&str>)> {
    let name = word
        .strip_prefix("--")
        .or_else(|| word.strip_prefix('-'))
        .filter(|name| !name.is_empty() && !name.starts_with('-'))?;
    Some(match name.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (name, None),
    })
}

/// One of the person's words, read as agy reads its arguments.
enum Word<'a> {
    /// An option, with its value when it takes one.
    Option(&'a String, &'a str, Option<&'a str>),
    /// The first word that is neither an option nor an option's value.
    Plain(&'a String),
}

/// The person's `args` as agy reads them, up to the first plain word, which
/// ends agy's options.
fn words(args: &[String]) -> Vec<Word<'_>> {
    let mut read = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            break;
        }
        let Some((name, inline)) = option(arg) else {
            read.push(Word::Plain(arg));
            break;
        };
        let value = match inline {
            Some(value) => Some(value),
            None if OPTIONS_WITH_VALUE.contains(&name) => rest.next().map(String::as_str),
            None => None,
        };
        read.push(Word::Option(arg, name, value));
    }
    read
}

/// The value of the last `--settings` in `args`, which is the only one agy
/// keeps.
fn last_settings(args: &[String]) -> Option<(&String, &str)> {
    words(args).into_iter().rev().find_map(|word| match word {
        Word::Option(arg, SETTINGS_OPTION, value) => Some((arg, value.unwrap_or_default())),
        Word::Option(..) | Word::Plain(_) => None,
    })
}

/// What the value of a `--settings` is.
enum SettingsValue {
    /// A JSON object written inline.
    Inline(Map<String, Value>),
    /// A file's path.
    File,
    /// Text written as a JSON object that does not read as one.
    NotJson,
}

/// Read the value `text` of a `--settings`: inline when it starts as a JSON
/// object does, else a file's path.
fn settings_value(text: &str) -> SettingsValue {
    if !text.trim_start().starts_with('{') {
        return SettingsValue::File;
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(object)) => SettingsValue::Inline(object),
        Ok(_) | Err(_) => SettingsValue::NotJson,
    }
}

/// The `agent_state` values in which the input names the conversation agy shows;
/// in its others (sign-in, the trust question) the id is not yet the one it opens.
const STATES_WITH_CONVERSATION: &[&str] = &["idle", "working", "tool_use", "reviewing", "error"];

/// The report for one input of agy's title command; `None` in a state whose id is
/// not the conversation's. Each id counts as used: every conversation agy shows reopens.
fn report_of(input: &Value) -> Option<HookReport> {
    let state = input.get("agent_state")?.as_str()?;
    if !STATES_WITH_CONVERSATION.contains(&state) {
        return None;
    }
    let id = input
        .get("conversation_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (event, id) = if id.is_empty() {
        (SocketEvent::Nothing, None)
    } else {
        (SocketEvent::Used, Some(id.to_string()))
    };
    Some(HookReport {
        event,
        id,
        transcript_path: None,
        status: status_of(input, state),
    })
}

/// What an input whose `agent_state` is `state` says agy is doing.
fn status_of(input: &Value, state: &str) -> Option<TurnStatus> {
    let pending = input
        .get("tool_confirmation_pending")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let background = input
        .get("task_count")
        .and_then(Value::as_u64)
        .is_some_and(|count| count > 0)
        || input
            .get("subagents")
            .and_then(Value::as_array)
            .is_some_and(|subagents| {
                subagents.iter().any(|subagent| {
                    subagent.get("status").and_then(Value::as_str) == Some("running")
                })
            });
    Some(match state {
        _ if pending => TurnStatus::Permission,
        "reviewing" => TurnStatus::Permission,
        "tool_use" => TurnStatus::Question,
        "working" => TurnStatus::Working,
        "error" => TurnStatus::Failed,
        _ if background => TurnStatus::Working,
        "idle" => TurnStatus::Idle,
        _ => return None,
    })
}

/// A title command, and the settings object it is in.
type TitleCommand = (String, Map<String, Value>);

/// What a settings value says about the title.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Title {
    /// No title.
    Absent,
    /// A title command, and its settings object.
    Command(String, Map<String, Value>),
    /// A title of a kind dux cannot run.
    Other,
}

/// What `settings` says about the title.
fn title_of(settings: &Map<String, Value>) -> Title {
    let Some(title) = settings.get(TITLE_KEY) else {
        return Title::Absent;
    };
    let command = title
        .as_object()
        .filter(|object| object.get("type").and_then(Value::as_str) == Some("command"))
        .and_then(|object| {
            let command = object.get("command")?.as_str()?;
            Some((command.to_string(), object.clone()))
        });
    match command {
        Some((command, object)) => Title::Command(command, object),
        None => Title::Other,
    }
}

/// What a launch passes to agy: the person's `args` without their
/// `--settings`, dux's settings value, and the title command the helper runs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Settled {
    /// The person's arguments, without any `--settings`.
    persons_args: Vec<String>,
    /// The one `--settings` value agy gets.
    settings: String,
    /// The person's own title command.
    title_command: Option<String>,
}

/// Why dux could not take the person's title command.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TitleTrouble {
    /// agy's settings file could not be read, with the reason.
    FileUnread(PathBuf, String),
    /// A title that is not a command: in agy's settings file when given, else
    /// in the person's `--settings`.
    NotACommand(Option<PathBuf>),
}

/// Settle a launch: dux's title runs `duxs_command`; the person's own comes from their
/// last `--settings`, else agy's settings file. `None` when that `--settings` is not
/// inline JSON.
fn settle(
    persons_args: &[String],
    duxs_command: &str,
    home: Option<&Path>,
) -> Option<(Settled, Option<TitleTrouble>)> {
    let mut settings = match last_settings(persons_args).map(|(_, value)| settings_value(value)) {
        Some(SettingsValue::Inline(settings)) => settings,
        Some(SettingsValue::File | SettingsValue::NotJson) => return None,
        None => Map::new(),
    };
    let (title, trouble) = match title_of(&settings) {
        Title::Command(command, object) => (Some((command, object)), None),
        Title::Other => (None, Some(TitleTrouble::NotACommand(None))),
        Title::Absent => home.map_or((None, None), home_title_command),
    };
    let (title_command, mut duxs_title) = title.map_or((None, Map::new()), |(command, object)| {
        (Some(command), object)
    });
    duxs_title.insert("type".to_string(), Value::from("command"));
    duxs_title.insert("command".to_string(), Value::from(duxs_command));
    settings.insert(TITLE_KEY.to_string(), Value::Object(duxs_title));
    Some((
        Settled {
            persons_args: without_settings(persons_args),
            settings: Value::Object(settings).to_string(),
            title_command,
        },
        trouble,
    ))
}

/// `args` without any `--settings` and its value.
fn without_settings(args: &[String]) -> Vec<String> {
    let mut kept = Vec::with_capacity(args.len());
    let mut rest = args.iter();
    let mut options = true;
    while let Some(arg) = rest.next() {
        if options {
            match option(arg) {
                Some((SETTINGS_OPTION, inline)) => {
                    if inline.is_none() {
                        rest.next();
                    }
                    continue;
                }
                Some((name, None)) if OPTIONS_WITH_VALUE.contains(&name) => {
                    kept.push(arg.clone());
                    kept.extend(rest.next().cloned());
                    continue;
                }
                Some(_) => {}
                None => options = false,
            }
            if arg == "--" {
                options = false;
            }
        }
        kept.push(arg.clone());
    }
    kept
}

/// The title command in agy's settings file under `home` with its title
/// settings object, and what kept dux from taking one. A missing file has none.
fn home_title_command(home: &Path) -> (Option<TitleCommand>, Option<TitleTrouble>) {
    let path = home.join(SETTINGS_FILE);
    let unread = |why: String| (None, Some(TitleTrouble::FileUnread(path.clone(), why)));
    let text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(err) => return unread(err.kind().to_string()),
    };
    match serde_json::from_slice::<Value>(&text) {
        Ok(Value::Object(settings)) => match title_of(&settings) {
            Title::Absent => (None, None),
            Title::Command(command, object) => (Some((command, object)), None),
            Title::Other => (None, Some(TitleTrouble::NotACommand(Some(path)))),
        },
        Ok(_) | Err(_) => unread("it is not a JSON object".to_string()),
    }
}

/// What the person is told once about `trouble` with their title for `provider`'s
/// tabs, and the name it is said under; it names the file and the reason, never its text.
fn title_notice(provider: &str, trouble: &TitleTrouble) -> (String, crate::prose::Prose) {
    let start = crate::prose::Prose::new()
        .text("Tabs of ")
        .name(provider)
        .text(" show no title of yours: ");
    match trouble {
        TitleTrouble::FileUnread(path, why) => (
            format!("agy_title_unread:{provider}"),
            start
                .text("dux could not read the title command in ")
                .name(path.display().to_string())
                .text(format!(
                    " ({why}). Make that file readable JSON, or give the title in a "
                ))
                .name(format!("--{SETTINGS_OPTION}"))
                .text(" JSON text in the provider's ")
                .name("args")
                .text(", to have it shown again."),
        ),
        TitleTrouble::NotACommand(source) => {
            let mut sentence = start.text("your title in ");
            if let Some(path) = source {
                sentence.push_name(path.display().to_string());
            } else {
                sentence.push_text("the provider's ");
                sentence.push_name(format!("--{SETTINGS_OPTION}"));
            }
            (
                format!("agy_title_not_a_command:{provider}"),
                sentence
                    .text(" is not a command, which is the only kind dux can run beside its own. Make it a title of type ")
                    .name("command")
                    .text(" that prints your title to have it shown again."),
            )
        }
    }
}

/// Whether this process has said in `dux.log` that agy starts without dux's
/// settings because this dux does not know its own path.
static SAID_NO_PATH: AtomicBool = AtomicBool::new(false);

/// Google Antigravity CLI.
#[derive(Debug)]
pub(super) struct Agy;

/// Google Antigravity CLI, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&Agy);

impl Cli for Agy {
    fn name(&self) -> &'static str {
        "agy"
    }

    fn display_name(&self) -> &'static str {
        "Antigravity"
    }

    /// agy answers with its bare version, taken as agy's for a command named `agy`.
    fn version_in(&self, words: &[&str], asked_as: AskedAs) -> Option<Version> {
        match words {
            [version] if asked_as == AskedAs::ThisCli => Version::parse(version),
            _ => None,
        }
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["AGY_*", "ANTIGRAVITY_*", "GEMINI_*"]
    }

    fn conversation_marks(&self) -> &'static [&'static str] {
        &["ANTIGRAVITY_CONVERSATION_ID"]
    }

    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch {
            args: &[],
            variable: Some(NO_UPDATE),
        }
    }

    /// A person's own `agy` block is left as written.
    fn shipped_provider(&self) -> Option<ShippedProvider> {
        Some(ShippedProvider {
            resume_args: Some(&["--continue"]),
            // Not measured. `bare` is the do-nothing form.
            web_dragdrop_paste: WebDragDropPaste::Bare,
            ..ShippedProvider::default()
        })
    }

    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        crate::conversation::report::launch_variables(NO_UPDATE, secret)
    }

    /// Merges dux's title into the person's settings, reading agy's settings file
    /// when theirs has no title. The person's arguments then run without their `--settings`.
    fn prepare_launch(
        &self,
        request: &mut AgentLaunchRequest,
        launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        let Some(dux) = crate::conversation::report::report_binary() else {
            if !SAID_NO_PATH.swap(true, Ordering::Relaxed) {
                crate::logger::warn(
                    "Antigravity starts without dux's title command, so its tabs do not follow a \
                     switch of conversation: this dux does not know its own path.",
                );
            }
            return LaunchPreparation::with_args(
                request.plan.launch_args(&request.provider_config),
            );
        };
        let environment = crate::pty::launch_environment(
            Path::new(request.session.directory()),
            launch_env,
            &request.identity,
            Some(&request.agent_environment),
        );
        let home = environment
            .iter()
            .find(|(name, _)| name == "HOME")
            .map(|(_, value)| PathBuf::from(value))
            .filter(|home| !home.as_os_str().is_empty());
        let agy = self.name();
        // The launcher's path stays when an update removes this dux, so agy's title
        // goes on; without the launcher, the title names this dux.
        let duxs_command = match crate::conversation::launcher::launcher_for_user() {
            Some(launcher) => format!(
                "{} {agy}",
                crate::shell_quote::single_quote(&launcher.to_string_lossy())
            ),
            None => format!(
                "{} {} {agy}",
                crate::shell_quote::single_quote(&dux.to_string_lossy()),
                crate::conversation::helper::SUBCOMMAND
            ),
        };
        let Some((settled, trouble)) = settle(
            &request.provider_config.args,
            &duxs_command,
            home.as_deref(),
        ) else {
            return LaunchPreparation::with_args(
                request.plan.launch_args(&request.provider_config),
            );
        };
        match &trouble {
            Some(TitleTrouble::FileUnread(path, why)) => crate::logger::warn(&format!(
                "tab {} starts Antigravity without the title command of {}, because dux could not \
                 read it: {why}.",
                request.tab_id,
                path.display()
            )),
            Some(TitleTrouble::NotACommand(_)) => crate::logger::warn(&format!(
                "tab {} starts Antigravity with dux's title command in place of your title, which \
                 is not a command dux can run beside its own.",
                request.tab_id
            )),
            None => {}
        }
        request
            .plan
            .args
            .extend([format!("--{SETTINGS_OPTION}"), settled.settings]);
        let config = crate::config::ProviderCommandConfig {
            args: settled.persons_args,
            ..request.provider_config.clone()
        };
        LaunchPreparation {
            env: settled
                .title_command
                .map(|command| (TITLE_COMMAND_VARIABLE.to_string(), command))
                .into_iter()
                .collect(),
            said_once: trouble.map(|trouble| title_notice(request.provider.as_str(), &trouble)),
            ..LaunchPreparation::with_args(request.plan.launch_args(&config))
        }
    }

    /// A report, and no text of its own: the person's title command prints the title.
    fn read_hook(&self, input: &Value, _env: &HelperEnv) -> HelperAnswer {
        HelperAnswer {
            report: report_of(input),
            output: None,
        }
    }

    /// agy waits for its title command to exit and its output to close.
    fn report_runs_apart(&self) -> bool {
        true
    }

    /// The person's title command, from [`TITLE_COMMAND_VARIABLE`].
    fn command_to_become(&self) -> Option<String> {
        std::env::var(TITLE_COMMAND_VARIABLE)
            .ok()
            .filter(|command| !command.trim().is_empty())
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }

    #[cfg(test)]
    fn samples(&self) -> super::interface::Samples {
        use super::interface::{ReportSample, Samples, Sent};
        let inputs: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/agy_title_inputs.json"))
                .expect("the fixture reads");
        let whole = inputs["whole_input"].clone();
        let mut idle = whole.clone();
        idle["agent_state"] = Value::from("idle");
        let mut empty = whole.clone();
        empty["conversation_id"] = Value::from("");
        let id = "4d22f7eb-e419-43a0-8ba7-2f38970ca8e2";
        Samples {
            reports: vec![
                ReportSample::used(Sent::Hook(whole), id).saying(TurnStatus::Working),
                ReportSample::used(Sent::Hook(idle), id).saying(TurnStatus::Idle),
                ReportSample::nothing_open(Sent::Hook(empty)).saying(TurnStatus::Working),
            ],
            unread: inputs["runs"]["trust_question"]
                .as_array()
                .expect("a run")
                .clone(),
            reporters: Some(crate::conversation::launcher::ensure_launcher),
            ..Samples::version("1.5.31", "1.5.31")
        }
    }
}

impl Conversations for Agy {
    fn first_version(&self) -> Version {
        Version::new(&[1, 5, 31])
    }

    /// None: its `--settings` joins on the launch worker, as it does for every start.
    fn create_args(&self, _id: Option<&ConversationId>) -> Vec<String> {
        Vec::new()
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        vec![CONVERSATION_OPTION.to_string(), id.to_string()]
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        use crate::conversation::UntrackingEffect;
        let found = |arg: &String, effect| UntrackingArg {
            arg: arg.clone(),
            effect,
        };
        words(args)
            .into_iter()
            .find_map(|word| match word {
                Word::Option(arg, name, _) => [
                    (CHOOSES_CONVERSATION, UntrackingEffect::ChoosesConversation),
                    (RUNS_WITHOUT_SCREEN, UntrackingEffect::RunsWithoutScreen),
                    (OPENS_WITH_PROMPT, UntrackingEffect::OpensWithPrompt),
                ]
                .into_iter()
                .find(|(names, _)| names.contains(&name))
                .map(|(_, effect)| found(arg, effect)),
                Word::Plain(word) => SUBCOMMANDS
                    .contains(&word.as_str())
                    .then(|| found(word, UntrackingEffect::RunsWithoutScreen)),
            })
            .or_else(|| {
                let (arg, value) = last_settings(args)?;
                match settings_value(value) {
                    SettingsValue::Inline(_) => None,
                    SettingsValue::File => Some(found(arg, UntrackingEffect::NamesSettingsFile)),
                    SettingsValue::NotJson => Some(found(arg, UntrackingEffect::SettingsNotJson)),
                }
            })
    }

    fn agent_from_before(&self) -> FromBefore {
        FromBefore::Continues
    }

    /// agy ignores an id it does not have, so it chooses its own.
    fn new_id(&self) -> Option<ConversationId> {
        None
    }

    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[&["-c"]]
    }

    /// agy opens a missing conversation empty.
    fn missing_reopen(&self) -> MissingReopen {
        MissingReopen::StaysOpen
    }

    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[("\" not found", MissingWording::Gone)]
    }

    /// Its title command reports through dux's helper, which reaches dux only over
    /// the control socket.
    fn needs_control_socket(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{UntrackingArg, UntrackingEffect};

    /// What a person sees of Antigravity that no other test reads.
    #[test]
    fn agys_name_version_plain_continue_resume_command_and_sentence_are_as_shipped() {
        let id = ConversationId::parse("abc").expect("an id");
        assert_eq!(CLI.display_name(), "Antigravity");
        assert_eq!(CLI.first_tracked_version(), Version::parse("1.5.31"));
        assert_eq!(CLI.plain_continue_args(), [["-c"]]);
        assert_eq!(CLI.resume_command_args(&id), ["--conversation", "abc"]);
        assert_eq!(
            CLI.missing_wording(&["Conversation \"abc\" not found".to_string()]),
            MissingWording::Gone
        );
    }

    const INPUTS: &str = include_str!("../../tests/fixtures/agy_title_inputs.json");

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn untracking(list: &[&str]) -> Option<(String, UntrackingEffect)> {
        Agy.untracking_arg(&args(list))
            .map(|UntrackingArg { arg, effect }| (arg, effect))
    }

    #[test]
    fn creating_starts_plain_and_reopening_names_the_conversation() {
        let id = ConversationId::parse("4d22f7eb-e419-43a0-8ba7-2f38970ca8e2").unwrap();
        assert_eq!(Agy.create_args(None), Vec::<String>::new());
        assert_eq!(Agy.reopen_args(&id), args(&["--conversation", id.as_str()]));
        assert!(Agy.launch_variables("secret").contains(&(
            "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
            "true".to_string()
        )));
    }

    #[test]
    fn the_persons_options_are_read_with_one_dash_or_two_and_with_an_equals_sign() {
        use UntrackingEffect::{ChoosesConversation, NamesSettingsFile, OpensWithPrompt};
        assert_eq!(
            untracking(&["-continue"]),
            Some(("-continue".to_string(), ChoosesConversation))
        );
        assert_eq!(
            untracking(&["--conversation=abc"]),
            Some(("--conversation=abc".to_string(), ChoosesConversation))
        );
        assert_eq!(
            untracking(&["-i", "hello"]),
            Some(("-i".to_string(), OpensWithPrompt))
        );
        assert_eq!(
            untracking(&["--print", "hi"]),
            Some(("--print".to_string(), UntrackingEffect::RunsWithoutScreen))
        );
        assert_eq!(
            untracking(&["-settings", "mine.json"]),
            Some(("-settings".to_string(), NamesSettingsFile))
        );
        assert_eq!(
            untracking(&["--model", "c"]),
            None,
            "a value is not an option"
        );
        assert_eq!(untracking(&["--sandbox", "--mode", "plan"]), None);
        assert_eq!(
            untracking(&["-cx"]),
            None,
            "agy joins no one-letter options"
        );
    }

    #[test]
    fn a_subcommand_after_options_turns_tracking_off_and_a_word_after_the_end_of_options_does_not()
    {
        assert_eq!(
            untracking(&["--mode", "plan", "models"]),
            Some(("models".to_string(), UntrackingEffect::RunsWithoutScreen))
        );
        assert_eq!(untracking(&["--", "login"]), None);
        assert_eq!(untracking(&["--sandbox", "hello"]), None);
    }

    #[test]
    fn only_the_last_settings_counts_and_a_file_or_text_that_is_not_json_there_turns_tracking_off()
    {
        assert_eq!(
            untracking(&["--settings", "mine.json", "--settings", r#"{"a":1}"#]),
            None
        );
        assert_eq!(
            untracking(&["--settings", r#"{"a":1}"#, "--settings=mine.json"]),
            Some((
                "--settings=mine.json".to_string(),
                UntrackingEffect::NamesSettingsFile
            ))
        );
        for not_json in ["{broken", r#"{"a":1}x"#] {
            assert_eq!(
                untracking(&["--settings", not_json]),
                Some(("--settings".to_string(), UntrackingEffect::SettingsNotJson)),
                "{not_json}"
            );
        }
    }

    fn settle_for(persons: &[&str], home: Option<&Path>) -> (Settled, Option<TitleTrouble>) {
        settle(&args(persons), DUXS_COMMAND, home).expect("inline settings")
    }

    fn settings_of(settled: &Settled) -> Value {
        serde_json::from_str(&settled.settings).expect("JSON")
    }

    const DUXS_COMMAND: &str = "'/opt/my dux/dux' report-conversation agy";

    #[test]
    fn the_persons_last_json_settings_keep_their_keys_and_hand_their_title_command_to_the_helper() {
        let (settled, trouble) = settle_for(
            &[
                "--model",
                "x",
                "--settings",
                r#"{"model":"first"}"#,
                "-settings=",
                "--sandbox",
                "--settings",
                r#"{"trustedWorkspaces":["/w"],"title":{"type":"command","command":"my-title --short","padding":1}}"#,
            ],
            None,
        );
        assert_eq!(trouble, None);
        assert_eq!(settled.persons_args, args(&["--model", "x", "--sandbox"]));
        assert_eq!(
            settings_of(&settled),
            serde_json::json!({
                "trustedWorkspaces": ["/w"],
                "title": {"type": "command", "command": DUXS_COMMAND, "padding": 1}
            })
        );
        assert_eq!(settled.title_command.as_deref(), Some("my-title --short"));
    }

    fn home_with(settings: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("home");
        let file = home.path().join(SETTINGS_FILE);
        std::fs::create_dir_all(file.parent().expect("folder")).expect("folder");
        std::fs::write(file, settings).expect("settings");
        home
    }

    #[test]
    fn without_a_title_in_their_settings_the_title_command_of_agys_own_file_is_taken_and_nothing_else()
     {
        let home = home_with(
            r#"{"model":"theirs","statusLine":{"type":"command","command":"sl"},"title":{"type":"command","command":"home-title","padding":3}}"#,
        );
        let (settled, trouble) = settle_for(&["--settings", r#"{"model":"x"}"#], Some(home.path()));
        assert_eq!(trouble, None);
        assert_eq!(settled.title_command.as_deref(), Some("home-title"));
        assert_eq!(
            settings_of(&settled),
            serde_json::json!({
                "model": "x",
                "title": {"type": "command", "command": DUXS_COMMAND, "padding": 3}
            }),
            "the title keeps its other fields, and agy still reads the rest of its file itself"
        );
        let (settled, _) = settle_for(
            &[
                "--settings",
                r#"{"title":{"type":"command","command":"mine"}}"#,
            ],
            Some(home.path()),
        );
        assert_eq!(settled.title_command.as_deref(), Some("mine"));
    }

    #[test]
    fn a_settings_file_that_is_missing_unreadable_or_without_a_command_title_runs_none() {
        let (settled, trouble) = settle_for(&[], Some(Path::new("/nowhere/at/all")));
        assert_eq!((settled.title_command, trouble), (None, None));
        let home = home_with("{not json");
        let (settled, trouble) = settle_for(&[], Some(home.path()));
        assert_eq!(settled.title_command, None);
        assert!(
            matches!(trouble, Some(TitleTrouble::FileUnread(..))),
            "{trouble:?}"
        );
        let home = home_with(r#"{"title":"static text"}"#);
        let (settled, trouble) = settle_for(&[], Some(home.path()));
        assert_eq!(settled.title_command, None);
        assert_eq!(
            trouble,
            Some(TitleTrouble::NotACommand(Some(
                home.path().join(SETTINGS_FILE)
            )))
        );
        assert_eq!(
            settings_of(&settled)["title"]["command"],
            DUXS_COMMAND,
            "dux's title still runs"
        );
    }

    #[test]
    fn trouble_with_the_persons_title_is_told_with_what_to_do_and_none_of_the_files_text() {
        let told = |persons: &[&str], home: &tempfile::TempDir| {
            let (_, trouble) = settle_for(persons, Some(home.path()));
            let (name, sentence) = title_notice("mine", &trouble.expect("trouble"));
            (name, sentence.plain())
        };
        let file = |home: &tempfile::TempDir| home.path().join(SETTINGS_FILE).display().to_string();

        let unread = home_with("{secret-words");
        let (unread_name, text) = told(&[], &unread);
        assert!(text.contains(&file(&unread)), "{text}");
        assert!(text.contains("is not a JSON object"), "{text}");
        assert!(text.contains("Tabs of mine "), "{text}");
        assert!(!text.contains("secret-words"), "{text}");

        let static_title = home_with(r#"{"title":"secret-words"}"#);
        let (file_name, text) = told(&[], &static_title);
        assert!(text.contains(&file(&static_title)), "{text}");
        assert!(text.contains("of type command"), "{text}");
        assert!(!text.contains("secret-words"), "{text}");

        let (theirs_name, text) = told(
            &[
                "--settings",
                r#"{"title":{"type":"text","text":"secret-words"}}"#,
            ],
            &static_title,
        );
        assert!(text.contains("--settings"), "{text}");
        assert!(!text.contains(&file(&static_title)), "{text}");
        assert!(!text.contains("secret-words"), "{text}");

        assert_ne!(unread_name, file_name);
        assert_eq!(
            file_name, theirs_name,
            "one title that is not a command is said once"
        );
    }

    #[test]
    fn a_last_settings_that_names_a_file_is_left_as_it_is() {
        assert_eq!(
            settle(&args(&["--settings", "mine.json"]), DUXS_COMMAND, None),
            None
        );
    }

    fn runs() -> Value {
        let all: Value = serde_json::from_str(INPUTS).expect("the fixture reads");
        all["runs"].clone()
    }

    /// What the helper reports for each input of recorded run `name`, as
    /// `(event, id)`, leaving out inputs it reports nothing for.
    fn reports(name: &str) -> Vec<(SocketEvent, Option<String>)> {
        runs()[name]
            .as_array()
            .expect("a run")
            .iter()
            .filter_map(report_of)
            .map(|report| (report.event, report.id))
            .collect()
    }

    #[test]
    fn nothing_is_reported_while_agy_signs_in_or_asks_about_trust() {
        assert_eq!(reports("trust_question"), Vec::new());
        let reopened = reports("good_reopen_of_an_empty_conversation");
        assert_ne!(reopened, Vec::new());
        assert!(
            reopened
                .iter()
                .all(|(event, id)| *event == SocketEvent::Used
                    && id.as_deref().is_some_and(|id| id.starts_with("72d0101c"))),
            "the id agy gives while it signs in is not yet reported: {reopened:?}"
        );
    }

    #[test]
    fn the_whole_input_gives_a_report_and_no_text() {
        let all: Value = serde_json::from_str(INPUTS).expect("the fixture reads");
        let env = crate::conversation::helper::HelperEnv {
            token: Some("t".repeat(32)),
            time_ms: 1,
        };
        let answer = Agy.read_hook(&all["whole_input"], &env);
        assert!(answer.report.is_some());
        assert_eq!(
            answer.output, None,
            "the person's own command prints the title"
        );
    }
}
