//! How dux starts and follows Codex conversations.
//!
//! Codex chooses a new conversation's id itself, so dux learns it from two places.
//! The window title, which dux asks for with `tui.terminal_title`, changes at every
//! switch: `<the id cut short>... | <the name>`, where an unnamed conversation's
//! name is its whole id. A `SessionStart` hook that runs dux's report launcher
//! reports the whole id over the control socket at the next message. The hook is
//! Codex's own feature, so it wins; the title stands in until it reports.
//!
//! Codex asks the person once to approve the hook and remembers the answer against
//! a hash of the hook's definition, so the definition is the same text for every
//! version and install and dux never passes a trust value of its own. A person who
//! declines has no `trusted_hash` for it in Codex's `config.toml`; dux reads that
//! file only once the launch's conversation has a history file beside it, so it is
//! the file the launch used, and answers a decline by no longer passing the hook.

use std::fmt::Write as _;
use std::io::{BufRead as _, Read as _};
use std::path::{Path, PathBuf};

use super::KnownCli;
use super::interface::{
    AskedAs, Cli, Conversations, FromBefore, NoticeWhileWorking, OwnBlock, ShippedProvider,
    TerminalReport, UpdateSwitch,
};
use crate::config::{ProviderCommandConfig, WebDragDropPaste};
use crate::conversation::helper::{HelperAnswer, HelperEnv};
use crate::conversation::{
    ArgNames, ConversationId, LaunchPreparation, MissingWording, UntrackingArg, Version,
};
use crate::worker::AgentLaunchRequest;

/// The `-c` setting that keeps Codex from checking for an update at start.
const NO_UPDATE_CHECK: &str = "check_for_update_on_startup=false";

/// dux's arguments for every tracked launch: no shared background server, no
/// update check, and a title that carries the conversation's id and name.
const BASE_ARGS: &[&str] = &[
    "--no-daemon",
    "-c",
    NO_UPDATE_CHECK,
    "-c",
    r#"tui.terminal_title=["thread-id","thread-title"]"#,
];

/// The setting that makes Codex notify whether or not it thinks its terminal
/// has focus, so a question it asks while it works on reaches dux.
const NOTIFICATION_CONDITION: &str = "tui.notification_condition";

/// [`NOTIFICATION_CONDITION`] as dux passes it.
const NOTIFY_ALWAYS: &str = r#"tui.notification_condition="always""#;

/// How many characters of the id the title shows before `...`.
const TITLE_ID_CHARS: usize = 29;

/// What separates the cut id from the name in the title.
const TITLE_SEPARATOR: &str = "... | ";

/// The key under which Codex keeps the person's approval of the first
/// `SessionStart` hook passed on the command line.
const APPROVAL_KEY: &str = "/<session-flags>/config.toml:session_start:0:0";

/// The argument that runs Codex's hooks without asking the person to trust them.
const BYPASS_HOOK_TRUST: &str = "--dangerously-bypass-hook-trust";

/// The most of a history file's first line dux reads.
const FIRST_LINE_LIMIT: u64 = 8 * 1024 * 1024;

/// The person's arguments that choose the conversation or its folder.
const CHOOSES_CONVERSATION: ArgNames = ArgNames {
    long: &["--cd", "--worktree"],
    short: &['C'],
};

/// The person's arguments that run Codex somewhere other than this tab's screen.
const RUNS_WITHOUT_SCREEN: ArgNames = ArgNames {
    long: &["--cloud", "--remote"],
    short: &[],
};

/// Codex's subcommands and aliases, hidden ones included, as of the first version
/// dux tracks. Each runs something other than a new conversation dux can follow.
const SUBCOMMANDS: &[&str] = &[
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "app",
    "remote-control",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "resume",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "fork",
    "exec-server",
    "features",
    "help",
    "responses-api-proxy",
];

/// The subcommands that pick an existing conversation.
const CHOOSING_SUBCOMMANDS: &[&str] = &["resume", "fork"];

/// Options that take the next argument as their value.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "-c",
    "--config",
    "--enable",
    "--disable",
    "--remote",
    "--remote-auth-token-env",
    "--env",
    "-m",
    "--model",
    "--local-provider",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-C",
    "--cd",
    "--add-dir",
    "-a",
    "--ask-for-approval",
];

/// Options that take every argument up to the next option as their values.
const OPTIONS_WITH_VALUES: &[&str] = &["-i", "--image"];

/// dux's arguments for every tracked launch, as words.
fn base_args() -> Vec<String> {
    BASE_ARGS.iter().map(|arg| (*arg).to_string()).collect()
}

/// The person's first word that is not an option or an option's value: a subcommand
/// or an opening prompt. Codex takes a subcommand only before a prompt.
fn first_plain_word(args: &[String]) -> Option<crate::conversation::UntrackingArg> {
    let mut words = args.iter().peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            return words
                .next()
                .map(|prompt| crate::conversation::UntrackingArg {
                    arg: prompt.clone(),
                    effect: crate::conversation::UntrackingEffect::OpensWithPrompt,
                });
        }
        if OPTIONS_WITH_VALUES.contains(&word.as_str()) {
            while words.next_if(|value| !value.starts_with('-')).is_some() {}
            continue;
        }
        if word.starts_with('-') {
            if OPTIONS_WITH_VALUE.contains(&word.as_str()) {
                words.next();
            }
            continue;
        }
        let effect = if CHOOSING_SUBCOMMANDS.contains(&word.as_str()) {
            crate::conversation::UntrackingEffect::ChoosesConversation
        } else if SUBCOMMANDS.contains(&word.as_str()) {
            crate::conversation::UntrackingEffect::RunsWithoutScreen
        } else {
            crate::conversation::UntrackingEffect::OpensWithPrompt
        };
        return Some(crate::conversation::UntrackingArg {
            arg: word.clone(),
            effect,
        });
    }
    None
}

/// The arguments the launch worker adds for the hook: none while `approval_hook` is
/// off, while the person's `args` set a `hooks.` key, or without the report launcher.
pub(super) fn hook_args(config: &ProviderCommandConfig) -> Vec<String> {
    if !config.approves_hook() || sets_hooks(&config.args) {
        return Vec::new();
    }
    crate::conversation::launcher::launcher_for_user()
        .and_then(|script| hook_definition(&script))
        .map_or_else(Vec::new, |definition| vec!["-c".to_string(), definition])
}

/// dux's `args` after the hook and the notification setting, so a `resume` among
/// them still follows both; it may write the launcher and reads Codex's config under
/// `codex_home`, so it runs on the launch worker.
pub(super) fn settle_args(
    config: &ProviderCommandConfig,
    codex_home: Option<&Path>,
    args: Vec<String>,
) -> Vec<String> {
    let mut settled = hook_args(config);
    settled.extend(notification_args(&config.args, codex_home));
    settled.extend(args);
    settled
}

/// The arguments that make Codex notify always, unless the person sets
/// [`NOTIFICATION_CONDITION`] themselves: in their `args`, in `config.toml` under
/// `codex_home`, or in the file of the profile their `args` name. Reads files.
fn notification_args(args: &[String], codex_home: Option<&Path>) -> Vec<String> {
    let in_args = config_values(args).any(|(key, value)| {
        toml::from_str::<toml::Table>(&format!("{key} = {value}"))
            .is_ok_and(|set| sets_notification(&set))
            || key == NOTIFICATION_CONDITION
    });
    let theirs = in_args
        || codex_home
            .is_some_and(|home| files_set_notification(home, profile_arg(args).as_deref()));
    if theirs {
        Vec::new()
    } else {
        vec!["-c".to_string(), NOTIFY_ALWAYS.to_string()]
    }
}

/// Whether the Codex config `config` sets [`NOTIFICATION_CONDITION`].
fn sets_notification(config: &toml::Table) -> bool {
    config
        .get("tui")
        .and_then(|tui| tui.get("notification_condition"))
        .is_some()
}

/// Whether `config.toml` under `codex_home`, or the file of `profile`, sets
/// [`NOTIFICATION_CONDITION`]; a file that is missing or not TOML sets nothing.
fn files_set_notification(codex_home: &Path, profile: Option<&str>) -> bool {
    let sets = |name: &str| {
        std::fs::read_to_string(codex_home.join(name))
            .ok()
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
            .is_some_and(|config| sets_notification(&config))
    };
    sets("config.toml")
        || profile
            .filter(|profile| !profile.is_empty() && !profile.contains('/'))
            .is_some_and(|profile| sets(&format!("{profile}.config.toml")))
}

/// Whether dux's own arguments `args` make Codex notify always, so a
/// notification while the person is at its tab is one Codex would not send.
pub(crate) fn notifies_for_dux(args: &[String]) -> bool {
    args.iter().any(|arg| arg == NOTIFY_ALWAYS)
}

/// Whether dux's own arguments `args` pass the hook.
pub(crate) fn passes_hook(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg.starts_with("hooks.SessionStart="))
}

/// Whether Codex may ask the person to approve the hook: dux passed it, and the
/// person's arguments neither turn Codex's hooks off nor run them untrusted.
pub(crate) fn asks_about_hook(person: &[String], dux: &[String]) -> bool {
    passes_hook(dux)
        && !person.iter().any(|arg| arg == BYPASS_HOOK_TRUST)
        && !disables_hooks(person)
}

/// The names Codex knows its hooks feature by: `codex_hooks` is the older one.
const HOOKS_FEATURE: [&str; 2] = ["hooks", "codex_hooks"];

/// Whether the person's `args` turn Codex's hooks feature off, with
/// `--disable` or a `features` value set with `-c`, under either name.
fn disables_hooks(args: &[String]) -> bool {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let disabled = match word.as_str() {
            "--disable" => words.next().map(String::as_str),
            other => other.strip_prefix("--disable="),
        };
        if disabled.is_some_and(|name| HOOKS_FEATURE.contains(&name)) {
            return true;
        }
    }
    config_values(args).any(|(key, value)| {
        toml::from_str::<toml::Table>(&format!("{key} = {value}"))
            .is_ok_and(|set| hooks_feature(&set) == Some(false))
    })
}

/// Whether the Codex config `config` turns the hooks feature on or off, under
/// either of its names; `None` when it does not say.
fn hooks_feature(config: &toml::Table) -> Option<bool> {
    let features = config.get("features")?;
    HOOKS_FEATURE
        .iter()
        .find_map(|name| features.get(*name).and_then(toml::Value::as_bool))
}

/// The profile the person's `args` name with `-p` or `--profile`, whose
/// config file Codex layers over its own.
pub(crate) fn profile_arg(args: &[String]) -> Option<String> {
    let mut words = args.iter();
    let mut profile = None;
    while let Some(word) = words.next() {
        let named = match word.as_str() {
            "-p" | "--profile" => words.next().map(String::as_str),
            other if OPTIONS_WITH_VALUE.contains(&other) => {
                words.next();
                None
            }
            other => other.strip_prefix("--profile=").or_else(|| {
                other
                    .strip_prefix("-p")
                    .filter(|_| !other.starts_with("--"))
            }),
        };
        if let Some(named) = named {
            profile = Some(named.to_string());
        }
    }
    profile
}

/// The text Codex's review lists the hook under; one constant, because Codex
/// trusts the hook by a hash of its whole definition.
const HOOK_NAME: &str = "dux: keeps this tab's conversation";

/// The hook's definition, for the launcher at `script`. Its text depends on
/// nothing else, because Codex asks again whenever it changes.
pub(crate) fn hook_definition(script: &Path) -> Option<String> {
    let script = script.to_str()?;
    let plain = !script.is_empty()
        && script
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b));
    let word = if plain {
        script.to_string()
    } else {
        crate::shell_quote::single_quote(script)
    };
    let command = toml_basic_string(&format!("{word} codex"));
    let name = toml_basic_string(HOOK_NAME);
    Some(format!(
        "hooks.SessionStart=[{{hooks=[{{type=\"command\",command={command},statusMessage={name}}}]}}]"
    ))
}

/// `text` as a TOML basic string, quotes included.
fn toml_basic_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Whether the person's `args` set a `hooks` key with `-c` or `--config`.
fn sets_hooks(args: &[String]) -> bool {
    config_values(args).any(|(key, _)| key == "hooks" || key.starts_with("hooks."))
}

/// The `key=value` pairs the person's `args` set with `-c` or `--config`,
/// each trimmed.
fn config_values(args: &[String]) -> impl Iterator<Item = (&str, &str)> {
    let mut words = args.iter();
    std::iter::from_fn(move || {
        loop {
            let word = words.next()?;
            let value = match word.as_str() {
                "-c" | "--config" => words.next().map(String::as_str),
                other => other
                    .strip_prefix("--config=")
                    .or_else(|| other.strip_prefix("-c="))
                    .or_else(|| other.strip_prefix("-c")),
            };
            if let Some(value) = value {
                let (key, value) = value.split_once('=').unwrap_or((value, ""));
                return Some((key.trim(), value.trim()));
            }
        }
    })
}

/// Where Codex keeps its files for the launch of `request`: [`codex_home`], with
/// the inherited `CODEX_HOME` only when the agent's environment lets it through.
pub(crate) fn launch_home(request: &AgentLaunchRequest) -> Option<PathBuf> {
    let inherited = if request.agent_environment.allows("CODEX_HOME") {
        std::env::var_os("CODEX_HOME")
    } else {
        None
    };
    codex_home(&request.env, inherited)
}

/// Where Codex keeps its files for a launch: `CODEX_HOME` from dux's `[env]`, else
/// the inherited one, else `~/.codex`.
pub(crate) fn codex_home(
    env: &[(String, String)],
    inherited: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    env.iter()
        .rev()
        .find(|(name, _)| name == "CODEX_HOME")
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| inherited.map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| home::home_dir().map(|home| home.join(".codex")))
}

/// What a Codex title says about the conversation on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleShows {
    /// A conversation with no name, whose whole id the title shows.
    Unnamed(ConversationId),
    /// A named conversation, of which the title shows the cut id.
    Named(String),
}

impl TitleShows {
    /// The id cut to the length a title shows.
    fn prefix(&self) -> &str {
        match self {
            Self::Unnamed(id) => id.as_str().get(..TITLE_ID_CHARS).unwrap_or(id.as_str()),
            Self::Named(prefix) => prefix,
        }
    }
}

/// What a title's text says, `None` for text that is not a Codex title with an
/// id, such as the empty title Codex sets at exit.
pub(crate) fn read_title(text: &[u8]) -> Option<TitleShows> {
    let text = std::str::from_utf8(text).ok()?;
    let (cut, name) = text.split_once(TITLE_SEPARATOR)?;
    let id_like = cut.chars().count() == TITLE_ID_CHARS
        && cut
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !id_like {
        return None;
    }
    match ConversationId::parse(name) {
        Some(id) if name.starts_with(cut) => Some(TitleShows::Unnamed(id)),
        _ => Some(TitleShows::Named(cut.to_string())),
    }
}

/// Whether a title's text is a Codex title with an id: the terminal scanner
/// hands such titles to the engine.
pub(crate) fn is_title(text: &[u8]) -> bool {
    read_title(text).is_some()
}

/// What dux learned from one title, once Codex's files were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TitleOutcome {
    /// The conversation on screen, used when it holds a message.
    Showing {
        /// The conversation.
        id: ConversationId,
        /// Whether it holds a message.
        used: bool,
    },
    /// The person is only looking at a subagent.
    Subagent(ConversationId),
    /// A cut id that no id seen in this launch and no history file completes.
    Pending(String),
}

/// Complete and check what `shows` says against the `seen` ids and the history
/// files under `codex_home`. Reads files: call it from a worker.
pub(crate) fn look_up_title(
    shows: &TitleShows,
    seen: &[ConversationId],
    codex_home: Option<&Path>,
) -> TitleOutcome {
    let sessions = codex_home.map(|home| home.join("sessions"));
    let files = sessions
        .as_deref()
        .map_or_else(Vec::new, |dir| history_files(dir, shows.prefix()));
    let (id, named) = match shows {
        TitleShows::Unnamed(id) => (id.clone(), false),
        TitleShows::Named(prefix) => {
            let mut from_seen: Vec<&ConversationId> = seen
                .iter()
                .filter(|id| id.as_str().starts_with(prefix.as_str()))
                .collect();
            from_seen.dedup();
            let completed = match from_seen.as_slice() {
                [one] => Some((*one).clone()),
                _ => match files.as_slice() {
                    [(one, _)] => Some(one.clone()),
                    _ => None,
                },
            };
            let Some(id) = completed else {
                return TitleOutcome::Pending(prefix.clone());
            };
            (id, true)
        }
    };
    let file = files
        .iter()
        .find(|(found, _)| *found == id)
        .map(|(_, path)| path);
    if file.is_some_and(|path| history_is_subagent(path)) {
        return TitleOutcome::Subagent(id);
    }
    TitleOutcome::Showing {
        used: named || file.is_some(),
        id,
    }
}

/// The history files under `sessions` whose id starts with `prefix`, with that
/// id. Codex names them `rollout-<time>-<id>.jsonl`, in a folder per day.
fn history_files(sessions: &Path, prefix: &str) -> Vec<(ConversationId, PathBuf)> {
    let mut found = Vec::new();
    let mut folders = vec![sessions.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let id = entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".jsonl"))
                .and_then(|stem| {
                    let start = stem.char_indices().rev().nth(35)?.0;
                    ConversationId::parse(&stem[start..])
                })
                .filter(|id| id.as_str().starts_with(prefix));
            if let (true, Some(id)) = (kind.is_file(), id) {
                found.push((id, path));
            }
        }
    }
    found.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    found.dedup_by(|a, b| a.0 == b.0);
    found
}

/// Whether the history file at `path` is a subagent's: its first line's
/// `source` is an object with `subagent`.
pub(crate) fn history_is_subagent(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut line = Vec::new();
    if std::io::BufReader::new(file.take(FIRST_LINE_LIMIT))
        .read_until(b'\n', &mut line)
        .is_err()
    {
        return false;
    }
    let Ok(first) = serde_json::from_slice::<serde_json::Value>(&line) else {
        return false;
    };
    let source = first
        .get("payload")
        .and_then(|payload| payload.get("source"))
        .or_else(|| first.get("source"));
    source.is_some_and(|source| source.get("subagent").is_some())
}

/// The history file of conversation `id` under `codex_home`, if Codex wrote one.
/// Reads folders, so it runs on a worker.
pub(crate) fn history_file(codex_home: &Path, id: &ConversationId) -> Option<PathBuf> {
    history_files(&codex_home.join("sessions"), id.as_str())
        .into_iter()
        .find(|(found, _)| found == id)
        .map(|(_, path)| path)
}

/// Whether the person approved dux's hook in the launch that showed `id`: `Some(false)`
/// when `config.toml` under `codex_home` has no `trusted_hash` for it. `None` when `id` has no
/// history file there (a wrapper may keep the launch's files elsewhere), a config is missing
/// or not TOML, or the hooks feature is off. Reads files: call it from a worker.
pub(crate) fn approval_answer(
    codex_home: &Path,
    profile: Option<&str>,
    id: &ConversationId,
) -> Option<bool> {
    history_file(codex_home, id)?;
    let read = |name: &str| -> Option<toml::Table> {
        let text = std::fs::read_to_string(codex_home.join(name)).ok()?;
        toml::from_str(&text).ok()
    };
    let config = read("config.toml")?;
    let profile_says = match profile {
        Some(profile) if profile.is_empty() || profile.contains('/') => return None,
        Some(profile) => hooks_feature(&read(&format!("{profile}.config.toml"))?),
        None => None,
    };
    if profile_says.or_else(|| hooks_feature(&config)) == Some(false) {
        return None;
    }
    let trusted = config
        .get("hooks")
        .and_then(|hooks| hooks.get("state"))
        .and_then(|state| state.get(APPROVAL_KEY))
        .and_then(|entry| entry.get("trusted_hash"))
        .and_then(toml::Value::as_str)
        .is_some_and(|hash| !hash.is_empty());
    Some(trusted)
}

/// What dux keeps about one Codex launch's titles.
#[derive(Clone, Debug, Default)]
pub(crate) struct TitleFollow {
    /// Where Codex keeps its files for this launch.
    pub codex_home: Option<PathBuf>,
    /// The profile the launch names, whose config file Codex layers over its
    /// own.
    pub profile: Option<String>,
    /// The whole ids seen in this launch, to complete a named title's cut id.
    pub seen: Vec<ConversationId>,
    /// The last title text handed to a worker, so a repeat is not read again.
    pub last_title: Option<Vec<u8>>,
    /// The number of the last title handed to a worker.
    pub asked: u64,
    /// The number of the last title whose answer was applied.
    pub applied: u64,
    /// Whether the launch passed the hook, the hook has not reported, and dux
    /// has not yet learned whether the person approved it.
    pub approval_unchecked: bool,
    /// A cut id no file completed yet.
    pub pending: Option<String>,
    /// Whether dux's arguments made this launch notify always: see [`notifies_for_dux`].
    pub notifies_for_dux: bool,
}

impl TitleFollow {
    /// Remember a whole id seen in this launch.
    pub(crate) fn saw(&mut self, id: &ConversationId) {
        if !self.seen.contains(id) {
            self.seen.push(id.clone());
        }
    }
}

/// What a Codex launch that ended left for dux to learn from Codex's files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unsettled {
    /// Where Codex keeps its files for the launch.
    pub codex_home: Option<PathBuf>,
    /// The whole ids the launch showed.
    pub seen: Vec<ConversationId>,
    /// A cut id no file completed yet.
    pub pending: Option<String>,
    /// The tab's recorded conversation, not known to hold a message.
    pub unused: Option<ConversationId>,
    /// The conversation the launch showed last, when it passed the hook and dux
    /// has not learned whether the person approved it.
    pub approval_of: Option<ConversationId>,
    /// The profile the launch named, whose config file Codex layers over its
    /// own.
    pub profile: Option<String>,
}

impl Unsettled {
    /// Whether there is anything to learn.
    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_none() && self.unused.is_none() && self.approval_of.is_none()
    }
}

/// What dux learned about a Codex launch that ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    /// The conversation the tab keeps, now known to hold a message.
    pub used: Option<ConversationId>,
    /// Whether the person approved dux's hook, when that could be learned.
    pub approved: Option<bool>,
    /// What no file answered yet, to look for again: Codex may still have been
    /// writing its files.
    pub(crate) left: Unsettled,
}

/// Learn what `unsettled` asks: the conversation a pending cut id names, whether the
/// recorded one holds a message, and the hook's approval. Reads files: call it from a worker.
pub(crate) fn settle(unsettled: &Unsettled) -> Settled {
    let Some(home) = unsettled.codex_home.as_deref() else {
        return Settled::default();
    };
    let mut left = Unsettled::default();
    let completed = unsettled.pending.as_ref().and_then(|prefix| {
        match look_up_title(
            &TitleShows::Named(prefix.clone()),
            &unsettled.seen,
            Some(home),
        ) {
            TitleOutcome::Showing { id, .. } => Some(id),
            TitleOutcome::Subagent(_) => None,
            TitleOutcome::Pending(prefix) => {
                left = Unsettled {
                    codex_home: unsettled.codex_home.clone(),
                    seen: unsettled.seen.clone(),
                    pending: Some(prefix),
                    ..Unsettled::default()
                };
                None
            }
        }
    });
    let used = completed.or_else(|| {
        unsettled
            .unused
            .clone()
            .filter(|id| history_file(home, id).is_some_and(|path| !history_is_subagent(&path)))
    });
    if used.is_none() && unsettled.unused.is_some() {
        left.codex_home.clone_from(&unsettled.codex_home);
        left.unused.clone_from(&unsettled.unused);
    }
    let profile = unsettled.profile.as_deref();
    let approved = unsettled.approval_of.as_ref().and_then(|id| {
        approval_answer(home, profile, id).or_else(|| {
            used.as_ref()
                .and_then(|used| approval_answer(home, profile, used))
        })
    });
    Settled {
        used,
        approved,
        left,
    }
}

/// `OpenAI` Codex.
#[derive(Debug)]
pub(super) struct Codex;

/// `OpenAI` Codex, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&Codex);

impl Cli for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        "Codex"
    }

    fn version_in(&self, words: &[&str], _asked_as: AskedAs) -> Option<Version> {
        match words {
            ["codex-cli", version, ..] => Version::parse(version),
            _ => None,
        }
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["OPENAI_*", "CODEX_*"]
    }

    fn conversation_marks(&self) -> &'static [&'static str] {
        &["CODEX_THREAD_ID"]
    }

    fn update_switch(&self) -> UpdateSwitch {
        UpdateSwitch {
            args: &["-c", NO_UPDATE_CHECK],
            variable: None,
        }
    }

    fn shipped_provider(&self) -> Option<ShippedProvider> {
        Some(ShippedProvider {
            resume_args: Some(&["resume", "--last"]),
            resume_wait_timeout_ms: None,
            install_hint: Some("brew install --cask codex"),
            // Measured: falls back to POSIX shell lexing and accepts only a
            // single token, so a bare path with a space fails silently.
            web_dragdrop_paste: WebDragDropPaste::SingleQuoted,
            own_block: OwnBlock::UnsetFilledIn,
        })
    }

    /// Codex files a paste of more than 1000 characters as large content before it
    /// looks for a path in it.
    fn attachment_char_limit(&self) -> Option<usize> {
        Some(1000)
    }

    fn hook_needs_approval(&self) -> bool {
        true
    }

    fn is_report_title(&self, text: &[u8]) -> bool {
        is_title(text)
    }

    fn read_report(&self, _text: &[u8], _secret: &str) -> TerminalReport {
        TerminalReport::Title
    }

    fn prepare_launch(
        &self,
        request: &mut AgentLaunchRequest,
        _launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        let home = launch_home(request);
        LaunchPreparation::with_args(crate::conversation::settle_duxs_args(
            request,
            |config, args| settle_args(config, home.as_deref(), args),
        ))
    }

    /// Reports the conversation the hook's input names, except a subagent's. Prints
    /// nothing: a `SessionStart` hook's output becomes text for the model.
    fn read_hook(&self, input: &serde_json::Value, _env: &HelperEnv) -> HelperAnswer {
        let Some(id) = input
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .and_then(ConversationId::parse)
        else {
            return HelperAnswer::default();
        };
        let transcript = input
            .get("transcript_path")
            .and_then(serde_json::Value::as_str);
        if transcript.is_some_and(|path| history_is_subagent(Path::new(path))) {
            return HelperAnswer::default();
        }
        HelperAnswer {
            report: Some(crate::conversation::helper::HookReport {
                event: crate::conversation::report::SocketEvent::Used,
                id: Some(id.as_str().to_string()),
                transcript_path: transcript.map(str::to_string),
                status: None,
            }),
            output: None,
        }
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }

    #[cfg(test)]
    fn samples(&self) -> super::interface::Samples {
        use super::interface::{ReportSample, Samples, Sent};
        let start = serde_json::json!({
            "session_id": "01a27ace-4615-7cf0-9230-328aef25941b",
            "transcript_path": "/nowhere/rollout.jsonl",
            "hook_event_name": "SessionStart",
            "source": "startup",
        });
        let subagent = serde_json::json!({
            "session_id": "01a27d2a-143c-78f3-99c6-9871acb29662",
            "transcript_path": concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codex/session-meta-subagent.jsonl"
            ),
        });
        Samples {
            reports: vec![ReportSample::used(
                Sent::Hook(start),
                "01a27ace-4615-7cf0-9230-328aef25941b",
            )],
            unread: vec![subagent, serde_json::json!({ "session_id": "--evil" })],
            reporters: Some(crate::conversation::launcher::ensure_launcher),
            ..Samples::version("codex-cli 0.177.4", "0.177.4")
        }
    }

    /// A question it asks while it works on keeps its record at working and
    /// sends only a notification.
    fn notice_while_working(&self) -> NoticeWhileWorking {
        NoticeWhileWorking::Question
    }
}

impl Conversations for Codex {
    fn first_version(&self) -> Version {
        Version::new(&[0, 177, 4])
    }

    fn create_args(&self, _id: Option<&ConversationId>) -> Vec<String> {
        base_args()
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        let mut args = base_args();
        args.extend(self.resume_command_args(id));
        args
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        crate::conversation::first_untracking_arg(args, &CHOOSES_CONVERSATION, &RUNS_WITHOUT_SCREEN)
            .or_else(|| first_plain_word(args))
    }

    fn agent_from_before(&self) -> FromBefore {
        FromBefore::Continues
    }

    /// Codex chooses a new conversation's id itself.
    fn new_id(&self) -> Option<ConversationId> {
        None
    }

    fn resume_command_args(&self, id: &ConversationId) -> Vec<String> {
        vec!["resume".to_string(), id.as_str().to_string()]
    }

    /// The provider's `resume_args` that follow are a subcommand.
    fn continue_args(&self) -> Vec<String> {
        base_args()
    }

    fn missing_sentences(&self) -> &'static [(&'static str, MissingWording)] {
        &[
            ("No saved session found with ID", MissingWording::Gone),
            ("no rollout found for thread id", MissingWording::Gone),
        ]
    }
}

#[cfg(test)]
mod launch_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/codex");

    /// What a person sees of Codex, and what Codex gets, that no other test reads.
    #[test]
    fn codexs_name_version_switch_continue_resume_command_and_sentences_are_as_shipped() {
        let id = ConversationId::parse("abc").expect("an id");
        assert_eq!(CLI.display_name(), "Codex");
        assert_eq!(CLI.first_tracked_version(), Version::parse("0.177.4"));
        assert_eq!(
            CLI.update_switch_args(),
            ["-c", "check_for_update_on_startup=false"]
        );
        assert_eq!(CLI.new_conversation_id(), None, "Codex chooses its own");
        assert_eq!(CLI.plain_continue_args(), [[""; 0]; 0]);
        assert_eq!(CLI.resume_command_args(&id), ["resume", "abc"]);
        for said in [
            "Error: No saved session found with ID abc",
            "Error: no rollout found for thread id abc",
        ] {
            assert_eq!(
                CLI.missing_wording(&[said.to_string()]),
                MissingWording::Gone,
                "{said}"
            );
        }
    }

    fn id(text: &str) -> ConversationId {
        ConversationId::parse(text).expect("an id")
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_string()).collect()
    }

    /// A Codex home holding a history file for each id, named as Codex names
    /// them, with the first line of `meta`.
    fn codex_home_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("home");
        let day = home.path().join("sessions/2026/12/15");
        std::fs::create_dir_all(&day).expect("day");
        for (id, meta) in files {
            let text = std::fs::read_to_string(Path::new(FIXTURES).join(meta)).expect("fixture");
            std::fs::write(
                day.join(format!("rollout-2026-12-15T23-42-55-{id}.jsonl")),
                text,
            )
            .expect("write");
        }
        home
    }

    #[test]
    fn a_title_reads_as_a_whole_id_or_a_cut_one_and_anything_else_is_none() {
        assert_eq!(
            read_title(b"01a27d29-197b-7ae1-a1cf-7b80a... | 01a27d29-197b-7ae1-a1cf-7b80a4684873"),
            Some(TitleShows::Unnamed(id(
                "01a27d29-197b-7ae1-a1cf-7b80a4684873"
            )))
        );
        assert_eq!(
            read_title(b"01a27d29-197b-7ae1-a1cf-7b80a... | Reply ok"),
            Some(TitleShows::Named("01a27d29-197b-7ae1-a1cf-7b80a".into()))
        );
        assert_eq!(
            read_title(b"01a27d29-197b-7ae1-a1cf-7b80a... | 01a27d2a-143c-78f3-99c6-9871acb29662"),
            Some(TitleShows::Named("01a27d29-197b-7ae1-a1cf-7b80a".into())),
            "a name that is another id is a name"
        );
        assert_eq!(read_title(b""), None);
        assert_eq!(read_title(b"my shell ... | x"), None);
        assert_eq!(read_title(b"DUX1 codex 7 10 - 0 abc"), None);
    }

    #[test]
    fn a_named_title_is_completed_from_the_ids_seen_and_then_from_one_file() {
        let home = codex_home_with(&[(
            "01a27d29-da84-7be0-8a38-d6423fdd8039",
            "session-meta-cli.jsonl",
        )]);
        let seen = [id("01a27d29-197b-7ae1-a1cf-7b80a4684873")];
        assert_eq!(
            look_up_title(
                &TitleShows::Named("01a27d29-197b-7ae1-a1cf-7b80a".into()),
                &seen,
                Some(home.path())
            ),
            TitleOutcome::Showing {
                id: seen[0].clone(),
                used: true
            },
            "seen, with no file, is used: a named conversation holds a message"
        );
        assert_eq!(
            look_up_title(
                &TitleShows::Named("01a27d29-da84-7be0-8a38-d6423".into()),
                &seen,
                Some(home.path())
            ),
            TitleOutcome::Showing {
                id: id("01a27d29-da84-7be0-8a38-d6423fdd8039"),
                used: true
            }
        );
    }

    #[test]
    fn a_cut_id_with_no_file_stays_pending_and_resolves_once_the_file_appears() {
        let home = codex_home_with(&[]);
        let shows = TitleShows::Named("01a27d29-da84-7be0-8a38-d6423".into());
        assert_eq!(
            look_up_title(&shows, &[], Some(home.path())),
            TitleOutcome::Pending("01a27d29-da84-7be0-8a38-d6423".into())
        );
        let day = home.path().join("sessions/2026/12/16");
        std::fs::create_dir_all(&day).expect("day");
        std::fs::copy(
            Path::new(FIXTURES).join("session-meta-cli.jsonl"),
            day.join("rollout-2026-12-16T00-00-01-01a27d29-da84-7be0-8a38-d6423fdd8039.jsonl"),
        )
        .expect("the file appears");
        assert_eq!(
            look_up_title(&shows, &[], Some(home.path())),
            TitleOutcome::Showing {
                id: id("01a27d29-da84-7be0-8a38-d6423fdd8039"),
                used: true
            }
        );
    }

    #[test]
    fn a_cut_id_two_files_fit_stays_pending() {
        let home = codex_home_with(&[
            (
                "01a27d29-da84-7be0-8a38-d6423fdd8039",
                "session-meta-cli.jsonl",
            ),
            (
                "01a27d29-da84-7be0-8a38-d6423fdd8040",
                "session-meta-cli.jsonl",
            ),
        ]);
        assert!(matches!(
            look_up_title(
                &TitleShows::Named("01a27d29-da84-7be0-8a38-d6423".into()),
                &[],
                Some(home.path())
            ),
            TitleOutcome::Pending(_)
        ));
    }

    #[test]
    fn a_whole_id_is_used_only_with_a_file_and_a_subagents_file_is_refused() {
        let home = codex_home_with(&[(
            "01a27d2a-143c-78f3-99c6-9871acb29662",
            "session-meta-subagent.jsonl",
        )]);
        let fresh = id("01a27d29-7f15-7692-8ceb-9263b96e1e2f");
        assert_eq!(
            look_up_title(&TitleShows::Unnamed(fresh.clone()), &[], Some(home.path())),
            TitleOutcome::Showing {
                id: fresh,
                used: false
            },
            "no file means a new conversation"
        );
        let subagent = id("01a27d2a-143c-78f3-99c6-9871acb29662");
        assert_eq!(
            look_up_title(
                &TitleShows::Unnamed(subagent.clone()),
                &[],
                Some(home.path())
            ),
            TitleOutcome::Subagent(subagent)
        );
    }

    #[test]
    fn the_hook_prints_nothing() {
        let env = crate::conversation::helper::HelperEnv {
            token: Some("t".into()),
            time_ms: 1,
        };
        let input = serde_json::json!({
            "session_id": "01a27ace-4615-7cf0-9230-328aef25941b",
            "hook_event_name": "SessionStart",
        });
        let answer = Codex.read_hook(&input, &env);
        assert!(answer.report.is_some());
        assert_eq!(
            answer.output, None,
            "a SessionStart hook's output becomes text for the model"
        );
    }

    #[test]
    fn the_hook_definition_is_one_fixed_text_for_a_launcher() {
        assert_eq!(
            hook_definition(Path::new("/home/ada/.config/dux/reporters/report")).as_deref(),
            Some(
                r#"hooks.SessionStart=[{hooks=[{type="command",command="/home/ada/.config/dux/reporters/report codex",statusMessage="dux: keeps this tab's conversation"}]}]"#
            )
        );
        assert_eq!(
            hook_definition(Path::new("/home/a b/it's/report")).as_deref(),
            Some(
                r#"hooks.SessionStart=[{hooks=[{type="command",command="'/home/a b/it'\\''s/report' codex",statusMessage="dux: keeps this tab's conversation"}]}]"#
            ),
            "a path that needs it is quoted for the shell, then for TOML"
        );
        let definition = hook_definition(Path::new("/home/a\"b/report")).expect("text");
        let value = definition
            .strip_prefix("hooks.SessionStart=")
            .expect("the key");
        let parsed: toml::Table = toml::from_str(&format!("v = {value}")).expect("valid TOML");
        assert_eq!(
            parsed["v"][0]["hooks"][0]["command"].as_str(),
            Some("'/home/a\"b/report' codex")
        );
        assert_eq!(
            parsed["v"][0]["hooks"][0]["statusMessage"].as_str(),
            Some("dux: keeps this tab's conversation"),
            "the name Codex's review lists the hook under"
        );
        assert!(!definition.contains(env!("CARGO_PKG_VERSION")));
    }

    const HOOK_CHILD_ENV: &str = "DUX_TEST_CODEX_HOOK_HOME";

    /// Run only by `the_hook_argument_is_byte_identical_for_every_dux_home`, in a
    /// process of its own whose `HOME` it chose.
    #[test]
    #[ignore = "helper process for the_hook_argument_is_byte_identical_for_every_dux_home"]
    fn print_the_hook_argument_for_this_user() {
        if std::env::var_os(HOOK_CHILD_ENV).is_none() {
            return;
        }
        crate::conversation::launcher::test_home::choose(
            &home::home_dir().expect("the home this process was given"),
        );
        let config = ProviderCommandConfig {
            command: "codex".into(),
            ..ProviderCommandConfig::default()
        };
        print!("{}", hook_args(&config).join("\n"));
    }

    #[test]
    fn the_hook_argument_is_byte_identical_for_every_dux_home() {
        let home = tempfile::tempdir().expect("home");
        let printed: Vec<Vec<u8>> = [("one", "xdg-one"), ("two", "xdg-two")]
            .into_iter()
            .map(|(dux_home, config_home)| {
                let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                    .args([
                        "--exact",
                        "known_cli::codex::tests::print_the_hook_argument_for_this_user",
                        "--ignored",
                        "--nocapture",
                        "--quiet",
                    ])
                    .env(HOOK_CHILD_ENV, "1")
                    .env("HOME", home.path())
                    .env("DUX_HOME", home.path().join(dux_home))
                    .env("XDG_CONFIG_HOME", home.path().join(config_home))
                    .output()
                    .expect("run the child");
                assert!(out.status.success(), "{out:?}");
                let text = String::from_utf8_lossy(&out.stdout);
                let start = text.find("-c\n").expect("the hook argument");
                let end = text[start..].find("]}]").expect("its end") + start + 3;
                text.as_bytes()[start..end].to_vec()
            })
            .collect();
        let script = crate::conversation::launcher::launcher_path(home.path());
        let expected = format!(
            "-c\nhooks.SessionStart=[{{hooks=[{{type=\"command\",command=\"{} codex\",statusMessage=\"dux: keeps this tab's conversation\"}}]}}]",
            script.display()
        );
        assert_eq!(String::from_utf8_lossy(&printed[0]), expected);
        assert_eq!(printed[0], printed[1]);
    }

    #[test]
    fn dux_makes_codex_notify_always_unless_the_person_sets_the_condition() {
        let ours = args(&["-c", r#"tui.notification_condition="always""#]);
        for theirs in [
            &["-c", r#"tui.notification_condition="never""#][..],
            &["--config=tui.notification_condition=unfocused"],
            &["-c", r#"tui={notification_condition="never"}"#],
        ] {
            assert_eq!(
                notification_args(&args(theirs), None),
                Vec::<String>::new(),
                "{theirs:?}"
            );
        }
        for not_it in [
            &["-c", "tui.notifications=false"][..],
            &["-m", "tui.notification_condition"],
            &[],
        ] {
            assert_eq!(notification_args(&args(not_it), None), ours, "{not_it:?}");
        }
    }

    #[test]
    fn the_condition_in_codexs_config_or_the_launchs_profile_keeps_dux_from_setting_it() {
        let ours = args(&["-c", NOTIFY_ALWAYS]);
        let none = Vec::<String>::new();
        let theirs = "[tui]\nnotification_condition = \"unfocused\"\n";
        let home = tempfile::tempdir().expect("home");
        let notices = |person: &[&str]| notification_args(&args(person), Some(home.path()));
        assert_eq!(notices(&[]), ours, "no config");
        std::fs::write(home.path().join("config.toml"), "[tui").expect("write");
        assert_eq!(notices(&[]), ours, "a config that is not TOML");
        std::fs::write(home.path().join("work.config.toml"), theirs).expect("write");
        assert_eq!(
            notices(&["-p", "work"]),
            none,
            "the profile the launch uses"
        );
        assert_eq!(notices(&[]), ours, "a profile the launch does not use");
        std::fs::write(home.path().join("config.toml"), theirs).expect("write");
        assert_eq!(notices(&[]), none, "config.toml");
    }

    #[test]
    fn the_persons_hooks_keep_dux_from_passing_its_own() {
        assert!(sets_hooks(&args(&["-c", "hooks.Stop=[]"])));
        assert!(sets_hooks(&args(&["--config=hooks.state={}"])));
        assert!(sets_hooks(&args(&["-chooks={}"])));
        assert!(sets_hooks(&args(&["-c=hooks.Stop=[]"])));
        assert!(!sets_hooks(&args(&["-c", "model=\"o4\"", "--search"])));
        assert!(!sets_hooks(&args(&["-c", "hooksmith=1"])));
        let off = ProviderCommandConfig {
            command: "codex".into(),
            approval_hook: Some(false),
            ..ProviderCommandConfig::default()
        };
        assert_eq!(hook_args(&off), Vec::<String>::new());
        let own = ProviderCommandConfig {
            command: "codex".into(),
            args: args(&["-c", "hooks.SessionStart=[]"]),
            ..ProviderCommandConfig::default()
        };
        assert_eq!(hook_args(&own), Vec::<String>::new());
    }

    #[test]
    fn subcommands_folder_options_and_an_opening_prompt_turn_tracking_off() {
        let found = |list: &[&str]| Codex.untracking_arg(&args(list)).map(|found| found.arg);
        assert_eq!(found(&["exec", "do it"]), Some("exec".into()));
        assert_eq!(found(&["-m", "o4", "resume"]), Some("resume".into()));
        assert_eq!(found(&["-C", "/elsewhere"]), Some("-C".into()));
        assert_eq!(found(&["--cd=/elsewhere"]), Some("--cd=/elsewhere".into()));
        assert_eq!(found(&["--remote", "x"]), Some("--remote".into()));
        assert_eq!(found(&["-m", "exec"]), None, "a value is not a subcommand");
        assert_eq!(found(&["--search", "-c", "model=\"o4\""]), None);
        // Subcommands of 0.177.4, a hidden one included.
        for word in [
            "agents",
            "queue",
            "doctor",
            "remote-control",
            "responses-api-proxy",
        ] {
            let found = Codex.untracking_arg(&args(&[word])).expect("a subcommand");
            assert_eq!(
                (found.arg.as_str(), found.effect),
                (
                    word,
                    crate::conversation::UntrackingEffect::RunsWithoutScreen
                ),
                "a subcommand, not a prompt"
            );
        }
        // Values of 0.177.4's options are neither a subcommand nor a prompt.
        assert_eq!(
            found(&["--remote-auth-token-env", "T", "--env", "e1", "--search"]),
            None
        );
        assert_eq!(
            found(&["-i", "a.png", "b.png", "--search"]),
            None,
            "-i takes every file up to the next option"
        );
        // Codex takes a subcommand only before a prompt, so a prompt leaves no
        // room for dux's `resume`.
        let prompt = Codex
            .untracking_arg(&args(&["-m", "o4", "fix the build"]))
            .expect("a prompt");
        assert_eq!(prompt.arg, "fix the build");
        assert_eq!(
            prompt.effect,
            crate::conversation::UntrackingEffect::OpensWithPrompt
        );
        assert_eq!(
            found(&["--", "exec"]),
            Some("exec".into()),
            "a prompt after --"
        );
    }

    #[test]
    fn approval_is_read_only_from_the_home_that_holds_the_conversation() {
        let shown = id("01a27d29-da84-7be0-8a38-d6423fdd8039");
        let home = codex_home_with(&[(shown.as_str(), "session-meta-cli.jsonl")]);
        assert_eq!(
            approval_answer(home.path(), None, &shown),
            None,
            "no config file"
        );
        for (fixture, approved) in [
            ("config-approved.toml", Some(true)),
            ("config-declined.toml", Some(false)),
        ] {
            std::fs::copy(
                Path::new(FIXTURES).join(fixture),
                home.path().join("config.toml"),
            )
            .expect("copy");
            assert_eq!(
                approval_answer(home.path(), None, &shown),
                approved,
                "{fixture}"
            );
        }
        // A wrapper that sets its own CODEX_HOME keeps the conversation, and its
        // approvals, somewhere else.
        let elsewhere = id("01a27d29-7f15-7692-8ceb-9263b96e1e2f");
        assert_eq!(approval_answer(home.path(), None, &elsewhere), None);
        std::fs::write(home.path().join("config.toml"), "not = [toml").expect("write");
        assert_eq!(approval_answer(home.path(), None, &shown), None);
        // With the hooks feature off Codex runs no hook and asks nothing.
        for off in [
            "[features]\nhooks = false\n",
            "[features]\ncodex_hooks = false\n",
        ] {
            std::fs::write(home.path().join("config.toml"), off).expect("write");
            assert_eq!(approval_answer(home.path(), None, &shown), None, "{off}");
        }
    }

    #[test]
    fn a_profile_that_turns_hooks_off_or_cannot_be_read_takes_no_answer() {
        let shown = id("01a27d29-197b-7ae1-a1cf-7b80a4684873");
        let home = codex_home_with(&[(shown.as_str(), "session-meta-cli.jsonl")]);
        std::fs::copy(
            Path::new(FIXTURES).join("config-declined.toml"),
            home.path().join("config.toml"),
        )
        .expect("copy");
        assert_eq!(
            approval_answer(home.path(), Some("work"), &shown),
            None,
            "no profile file"
        );
        for (profile, answer) in [
            ("[features]\nhooks = false\n", None),
            ("[features]\ncodex_hooks = false\n", None),
            ("not = [toml", None),
            ("model = \"o4\"\n", Some(false)),
        ] {
            std::fs::write(home.path().join("work.config.toml"), profile).expect("write");
            assert_eq!(
                approval_answer(home.path(), Some("work"), &shown),
                answer,
                "{profile}"
            );
        }
        // A profile that turns hooks back on wins over the base file.
        std::fs::write(
            home.path().join("config.toml"),
            "[features]\nhooks = false\n",
        )
        .expect("write");
        std::fs::write(
            home.path().join("work.config.toml"),
            "[features]\nhooks = true\n",
        )
        .expect("write");
        assert_eq!(
            approval_answer(home.path(), Some("work"), &shown),
            Some(false)
        );
    }

    #[test]
    fn the_profile_is_read_from_every_way_of_naming_it() {
        for person in [
            &["-p", "work"][..],
            &["--profile", "work"],
            &["--profile=work"],
            &["-pwork"],
            &["-m", "o4", "-p", "work"],
        ] {
            assert_eq!(
                profile_arg(&args(person)).as_deref(),
                Some("work"),
                "{person:?}"
            );
        }
        assert_eq!(profile_arg(&args(&["-m", "o4"])), None);
        assert_eq!(profile_arg(&args(&["-c", "-p"])), None, "a value of -c");
    }

    #[test]
    fn codex_asks_about_the_hook_only_with_its_hooks_on_and_their_trust_kept() {
        let hook = vec![
            "-c".to_string(),
            hook_definition(Path::new("/r/report")).expect("text"),
        ];
        assert!(asks_about_hook(&[], &hook));
        assert!(!asks_about_hook(&[], &[]), "no hook passed");
        assert!(asks_about_hook(&args(&["--disable", "web_search"]), &hook));
        assert!(asks_about_hook(
            &args(&["-c", "features={hooks=true}"]),
            &hook
        ));
        assert!(asks_about_hook(&args(&["-m", "hooks"]), &hook));
        for person in [
            &["--disable", "hooks"][..],
            &["--disable=hooks"],
            &["-c", "features.hooks=false"],
            &["--config", "features.hooks = false"],
            &["--config=features.hooks=false"],
            &["-cfeatures.hooks=false"],
            &["--disable", "codex_hooks"],
            &["-c", "features.codex_hooks=false"],
            &["-c", "features={hooks=false}"],
            &["-c", "features = { codex_hooks = false }"],
            &["--dangerously-bypass-hook-trust"],
        ] {
            assert!(!asks_about_hook(&args(person), &hook), "{person:?}");
        }
    }

    #[test]
    fn codex_home_comes_from_env_then_what_is_inherited_then_the_home_folder() {
        let env = vec![("CODEX_HOME".to_string(), "/from/env".to_string())];
        assert_eq!(
            codex_home(&env, Some("/inherited".into())),
            Some(PathBuf::from("/from/env"))
        );
        assert_eq!(
            codex_home(&[], Some("/inherited".into())),
            Some(PathBuf::from("/inherited"))
        );
        assert_eq!(
            codex_home(&[], None),
            home::home_dir().map(|home| home.join(".codex"))
        );
    }
}
