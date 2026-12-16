//! How dux starts and follows `OpenCode` conversations.
//!
//! dux chooses a new conversation's id in `OpenCode`'s own shape and starts and
//! reopens it the same way, with `--session`: `OpenCode` opens the conversation
//! when it exists and gives that id to the one its first message makes when it
//! does not. A plugin dux writes into its reporters folder runs inside the
//! `OpenCode` of each launch, passed in [`CONFIG_VARIABLE`] beside the person's
//! own plugins, and prints a signed line whenever the route on screen changes:
//! a conversation, or the home screen. Before a reopen, dux asks `OpenCode`
//! whether the conversation exists, because a missing one opens empty and
//! silent.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::bounded_command::{ChildGroup, CommandOutcome, run_command_with_timeout};
use crate::worker::AgentLaunchRequest;

use super::{ConversationId, LaunchPreparation, MissingWording, TabStart};

/// Whether dux keeps `OpenCode`'s conversations.
pub(super) const TRACKED: bool = true;

/// Whether an agent that ran it before continues its earlier conversation once.
pub(super) const CONTINUES_FROM_BEFORE: bool = true;

/// Whether dux chooses a new conversation's id.
pub(super) const PICKS_ID: bool = true;

/// `resume_args` that are the plain "continue", besides the shipped `--continue`.
pub(super) const PLAIN_CONTINUE: &[&[&str]] = &[&["-c"]];

/// What `OpenCode` says when a conversation does not open, and how dux words it.
/// A missing one opens empty and says nothing, so dux asks before a reopen.
pub(super) const SENTENCES: &[(&str, MissingWording)] = &[];

/// A reopen counts as opened only once the plugin reports the conversation
/// dux asked for: a missing one shows the home screen instead.
pub(super) const FIRST_REPORT_CONFIRMS_REOPEN: bool = true;

/// The option that names the conversation, to make or to open.
const SESSION_OPTION: &str = "--session";

/// The update switch: `OpenCode` does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("OPENCODE_DISABLE_AUTOUPDATE", "true");

/// The variable that carries the person's `cli.json` settings for one process.
/// A `plugins` list in it replaces the one in `cli.json`.
const CONFIG_VARIABLE: &str = "OPENCODE_CLI_CONFIG_CONTENT";

/// The variable that moves `OpenCode`'s config folder.
const CONFIG_DIR_VARIABLE: &str = "OPENCODE_CONFIG_DIR";

/// The plugin's folder inside dux's reporters folder, and its file.
const PLUGIN_FOLDER: &str = "opencode";
const PLUGIN_FILE: &str = "tui.ts";

/// The plugin's source. It runs inside `OpenCode`.
const PLUGIN_SOURCE: &str = include_str!("opencode_tui.ts");

/// How long dux waits for `OpenCode` to say whether a conversation exists.
const EXISTENCE_LIMIT: Duration = Duration::from_secs(5);

/// The text `OpenCode` answers with for a conversation that does not exist.
const NOT_FOUND: &str = "SessionNotFoundError";

/// The person's arguments that choose the conversation.
const CHOOSES_CONVERSATION: super::ArgNames = super::ArgNames {
    long: &["--continue", "--session"],
    short: &['c', 's'],
};

/// The person's arguments that run `OpenCode` without a screen.
const RUNS_WITHOUT_SCREEN: super::ArgNames = super::ArgNames {
    long: &["--prompt"],
    short: &[],
};

/// The root options that take a value as the next word.
const OPTIONS_WITH_VALUE: &[&str] = &["--server", "--session", "-s", "--prompt"];

/// `OpenCode`'s subcommands. The first word of `args` that is not an option is
/// one of these or the folder to start in.
const SUBCOMMANDS: &[&str] = &[
    "upgrade",
    "update",
    "uninstall",
    "acp",
    "api",
    "debug",
    "auth",
    "login",
    "mcp",
    "plugin",
    "models",
    "stats",
    "mini",
    "run",
    "session",
    "service",
    "machine",
    "pair",
    "serve",
];

/// The options that pick the server `OpenCode` talks to.
const SERVER_OPTION: &str = "--server";
const STANDALONE_OPTION: &str = "--standalone";

/// A new id in `OpenCode`'s own shape: `ses_`, 12 hex digits made from the time
/// so a newer one sorts first, and 14 random letters and digits.
pub(super) fn new_id() -> ConversationId {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let count = {
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if last.0 == now_ms {
            last.1 += 1;
        } else {
            *last = (now_ms, 1);
        }
        last.1
    };
    let time = !(now_ms.wrapping_mul(0x1000).wrapping_add(count)) & 0xffff_ffff_ffff;
    let mut raw = [0u8; 14];
    if getrandom::fill(&mut raw).is_err() {
        // Without the system's randomness the letters still differ from any
        // earlier id's, from a fresh UUID's own randomness.
        raw.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..14]);
    }
    let random: String = raw
        .iter()
        .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
        .collect();
    ConversationId(format!("ses_{time:012x}{random}"))
}

pub(super) fn create_args(id: Option<&ConversationId>) -> Vec<String> {
    id.map_or_else(Vec::new, reopen_args)
}

pub(super) fn reopen_args(id: &ConversationId) -> Vec<String> {
    vec![SESSION_OPTION.to_string(), id.as_str().to_string()]
}

pub(super) fn resume_command_args(id: &ConversationId) -> Vec<String> {
    reopen_args(id)
}

pub(super) fn launch_variables(secret: &str) -> Vec<(String, String)> {
    vec![
        (NO_UPDATE.0.to_string(), NO_UPDATE.1.to_string()),
        (
            super::report::TOKEN_VARIABLE.to_string(),
            secret.to_string(),
        ),
    ]
}

pub(super) fn untracking_arg(args: &[String]) -> Option<super::UntrackingArg> {
    super::first_untracking_arg(args, &CHOOSES_CONVERSATION, &RUNS_WITHOUT_SCREEN).or_else(|| {
        first_word(args)
            .filter(|word| SUBCOMMANDS.contains(&word.as_str()))
            .map(|word| super::UntrackingArg {
                arg: word.clone(),
                effect: super::UntrackingEffect::RunsWithoutScreen,
            })
    })
}

/// The first of `args` that is neither an option nor an option's value.
fn first_word(args: &[String]) -> Option<&String> {
    let mut takes_value = false;
    args.iter().find(|arg| {
        if std::mem::take(&mut takes_value) {
            return false;
        }
        if arg.starts_with('-') {
            takes_value = OPTIONS_WITH_VALUE.contains(&arg.as_str());
            return false;
        }
        true
    })
}

/// The plugin reports by itself, so no hook runs the helper.
pub(super) fn helper_answer(
    _input: &serde_json::Value,
    _env: &super::helper::HelperEnv,
) -> super::helper::HelperAnswer {
    super::helper::HelperAnswer::default()
}

/// The work a tracked launch needs before `OpenCode` starts, on the launch's
/// worker: ask whether the conversation it reopens exists, and pass the plugin.
pub(super) fn prepare_launch(request: &AgentLaunchRequest) -> LaunchPreparation {
    let lookup = |name: &str| launch_value(&request.env, name);
    if let TabStart::Reopen(id) = &request.plan.start {
        let existence = conversation_exists(
            &request.provider_config.command,
            &request.provider_config.args,
            id,
            Path::new(request.session.directory()),
            EXISTENCE_LIMIT,
        );
        crate::logger::debug(&format!(
            "asked OpenCode whether conversation {id} of tab {} exists: {existence:?}",
            request.tab_id
        ));
        if existence == Existence::NotFound {
            return LaunchPreparation {
                missing: Some(MissingWording::Gone),
                ..LaunchPreparation::default()
            };
        }
    }
    // Test builds write the plugin only into a home folder a test chose.
    #[cfg(any(test, feature = "test-support"))]
    let Some(home) = test_home::HOME.with_borrow(Clone::clone).map(Some) else {
        return LaunchPreparation::default();
    };
    #[cfg(not(any(test, feature = "test-support")))]
    let home = home::home_dir();
    match plugin_variable(home, &lookup) {
        Ok(value) => LaunchPreparation {
            env: vec![(CONFIG_VARIABLE.to_string(), value)],
            ..LaunchPreparation::default()
        },
        Err(why) => {
            crate::logger::warn(&format!(
                "tab {} starts OpenCode without dux's plugin: {}",
                request.tab_id,
                why.plain()
            ));
            LaunchPreparation {
                warning: Some(why),
                ..LaunchPreparation::default()
            }
        }
    }
}

/// The value `name` has for the launch: from the person's `[env]` and the
/// project's, else from dux's own environment.
fn launch_value(env: &[(String, String)], name: &str) -> Option<String> {
    env.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(name).ok())
}

/// [`CONFIG_VARIABLE`] for a launch, with dux's plugin written first; or what a
/// person is told when it cannot be passed.
fn plugin_variable(
    home: Option<PathBuf>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<String, crate::prose::Prose> {
    let not_followed = |what: crate::prose::Prose| {
        what.text(" The tab keeps the conversation it started with, and dux does not follow a switch inside OpenCode.")
    };
    let home =
        home.ok_or_else(|| {
            not_followed(crate::prose::Prose::new().text(
                "dux could not find your home folder, so OpenCode starts without dux's plugin.",
            ))
        })?;
    let plugin_dir =
        super::launcher::ensure_reporter_file(&home, PLUGIN_FOLDER, PLUGIN_FILE, PLUGIN_SOURCE)
            .map_err(|refused| {
                not_followed(
                    crate::prose::Prose::new()
                        .text("OpenCode starts without dux's plugin, because ")
                        .text(refused.to_string())
                        .text("."),
                )
            })?;
    let config_dir = config_dir(lookup, &home);
    let cli_json_path = config_dir.join("cli.json");
    let unread = |name: String| {
        not_followed(
            crate::prose::Prose::new()
                .text("OpenCode starts without dux's plugin, because dux could not read ")
                .name(name)
                .text(", which lists your own plugins. Fix it, and the next start passes both."),
        )
    };
    let cli_json = match std::fs::read_to_string(&cli_json_path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(unread(cli_json_path.display().to_string())),
    };
    let existing = lookup(CONFIG_VARIABLE);
    cli_config_content(
        existing.as_deref(),
        cli_json.as_deref(),
        &config_dir,
        &plugin_dir,
    )
    .map_err(|which| match which {
        Unread::Variable => unread(CONFIG_VARIABLE.to_string()),
        Unread::File => unread(cli_json_path.display().to_string()),
    })
}

/// `OpenCode`'s config folder: [`CONFIG_DIR_VARIABLE`], else `opencode` in the
/// XDG config folder, on every system.
fn config_dir(lookup: &dyn Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    if let Some(dir) = lookup(CONFIG_DIR_VARIABLE).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    lookup("XDG_CONFIG_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
        .join("opencode")
}

/// Which of the person's settings dux could not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unread {
    /// [`CONFIG_VARIABLE`], already set.
    Variable,
    /// `cli.json`.
    File,
}

/// The text of [`CONFIG_VARIABLE`] for one launch: the variable's own keys when
/// it is already set, and a `plugins` list of the person's plugins, then dux's.
/// The person's are the variable's own list when it has one, else `cli.json`'s
/// with relative paths made absolute from `config_dir`, the folder `cli.json`
/// is in.
fn cli_config_content(
    existing: Option<&str>,
    cli_json: Option<&str>,
    config_dir: &Path,
    plugin_dir: &Path,
) -> Result<String, Unread> {
    let mut settings = match existing {
        Some(text) => json_object(text).ok_or(Unread::Variable)?,
        None => serde_json::Map::new(),
    };
    let mut plugins = match settings.remove("plugins") {
        Some(serde_json::Value::Array(list)) => list,
        Some(_) => return Err(Unread::Variable),
        None => match cli_json {
            None => Vec::new(),
            Some(text) => match json_object(text).ok_or(Unread::File)?.remove("plugins") {
                None => Vec::new(),
                Some(serde_json::Value::Array(list)) => list
                    .into_iter()
                    .map(|entry| absolute_plugin(entry, config_dir))
                    .collect(),
                Some(_) => return Err(Unread::File),
            },
        },
    };
    let ours = serde_json::Value::String(plugin_dir.to_str().ok_or(Unread::File)?.to_string());
    if !plugins.contains(&ours) {
        plugins.push(ours);
    }
    settings.insert("plugins".to_string(), serde_json::Value::Array(plugins));
    Ok(serde_json::Value::Object(settings).to_string())
}

/// A plugin entry of `cli.json` with a relative path made absolute from
/// `config_dir`: a path written as `./…` or `../…`, alone or as the first
/// element of a `[path, options]` pair. Any other entry is kept as written.
fn absolute_plugin(entry: serde_json::Value, config_dir: &Path) -> serde_json::Value {
    let absolute = |path: &str| -> Option<String> {
        let relative = path
            .strip_prefix("./")
            .or_else(|| path.starts_with("../").then_some(path))?;
        config_dir.join(relative).to_str().map(str::to_string)
    };
    match entry {
        serde_json::Value::String(path) => {
            serde_json::Value::String(absolute(&path).unwrap_or(path))
        }
        serde_json::Value::Array(mut pair) => {
            if let Some(serde_json::Value::String(path)) = pair.first_mut()
                && let Some(made) = absolute(path)
            {
                *path = made;
            }
            serde_json::Value::Array(pair)
        }
        other => other,
    }
}

/// `text` as a JSON object, allowing the comments and trailing commas
/// `OpenCode` allows in its settings.
fn json_object(text: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str(&plain_json(text)).ok()? {
        serde_json::Value::Object(object) => Some(object),
        _ => None,
    }
}

/// `text` without `//` and `/* */` comments and without a comma before a
/// closing bracket, outside strings.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|next| *next != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut last = '\0';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            (']' | '}', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// What `OpenCode` answered when asked whether a conversation exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Existence {
    /// It does.
    Found,
    /// `OpenCode` says it does not.
    NotFound,
    /// No answer that says either: the launch goes ahead and the plugin's first
    /// report decides.
    Unknown,
}

/// Ask `command` through its own `api` whether conversation `id` exists, on the
/// server the person's `args` name if they name one, within `limit`.
fn conversation_exists(
    command: &str,
    person_args: &[String],
    id: &ConversationId,
    cwd: &Path,
    limit: Duration,
) -> Existence {
    // Test builds run only stand-ins a test wrote, never a developer's real CLI.
    #[cfg(any(test, feature = "test-support"))]
    if !Path::new(command).starts_with(std::env::temp_dir()) {
        return Existence::Unknown;
    }
    let mut asking = std::process::Command::new(command);
    asking
        .args(["api", "GET", &format!("/api/session/{id}")])
        .args(server_args(person_args))
        .current_dir(cwd)
        .env(NO_UPDATE.0, NO_UPDATE.1)
        .stdin(std::process::Stdio::null());
    match run_command_with_timeout(
        asking,
        ChildGroup::New,
        limit,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        command,
    ) {
        CommandOutcome::Completed(output) if output.status.success() => Existence::Found,
        CommandOutcome::Completed(output)
            if [&output.stdout, &output.stderr]
                .iter()
                .any(|text| String::from_utf8_lossy(text).contains(NOT_FOUND)) =>
        {
            Existence::NotFound
        }
        CommandOutcome::Completed(_)
        | CommandOutcome::TimedOut
        | CommandOutcome::Failed(_)
        | CommandOutcome::NotFound(_) => Existence::Unknown,
    }
}

/// The person's options that pick the server, in the order written.
fn server_args(args: &[String]) -> Vec<String> {
    let mut picked = Vec::new();
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        if arg == STANDALONE_OPTION || arg.starts_with(&format!("{SERVER_OPTION}=")) {
            picked.push(arg.clone());
        } else if arg == SERVER_OPTION {
            picked.push(arg.clone());
            picked.extend(words.next().cloned());
        }
    }
    picked
}

/// The home folder a test gives the plugin, on its own thread.
#[cfg(any(test, feature = "test-support"))]
pub mod test_home {
    thread_local! {
        /// Where the launches this thread prepares write the plugin; none
        /// leaves the plugin out.
        pub static HOME: std::cell::RefCell<Option<std::path::PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{UntrackingArg, UntrackingEffect};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn ids_have_opencodes_shape_and_ten_thousand_are_all_different() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            let id = new_id();
            let text = id.as_str();
            let body = text.strip_prefix("ses_").expect("starts with ses_");
            assert_eq!(body.chars().count(), 26, "{text}");
            let (time, random) = body.split_at(12);
            assert!(
                time.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "{text}"
            );
            assert!(random.bytes().all(|b| b.is_ascii_alphanumeric()), "{text}");
            assert!(seen.insert(text.to_string()), "{text} came twice");
        }
    }

    #[test]
    fn a_newer_id_sorts_before_an_older_one_as_opencodes_own_do() {
        let older = new_id();
        std::thread::sleep(Duration::from_millis(2));
        let newer = new_id();
        assert!(
            newer.as_str()[..16] < older.as_str()[..16],
            "{newer} {older}"
        );
    }

    #[test]
    fn creating_and_reopening_name_the_conversation_and_keep_updates_off() {
        let id = ConversationId::parse("ses_d854af984ffeUVp84sjuxNt8Fc").unwrap();
        assert_eq!(create_args(Some(&id)), args(&["--session", id.as_str()]));
        assert_eq!(reopen_args(&id), args(&["--session", id.as_str()]));
        assert_eq!(resume_command_args(&id), args(&["--session", id.as_str()]));
        let variables = launch_variables("secret");
        assert!(variables.contains(&(
            "OPENCODE_DISABLE_AUTOUPDATE".to_string(),
            "true".to_string()
        )));
        assert!(variables.contains(&(
            crate::conversation::report::TOKEN_VARIABLE.to_string(),
            "secret".to_string()
        )));
    }

    #[test]
    fn the_persons_conversation_choosing_arguments_and_subcommands_are_found() {
        let found = |arg: &str, effect| {
            Some(UntrackingArg {
                arg: arg.to_string(),
                effect,
            })
        };
        for (given, arg) in [
            (&["-c"][..], "-c"),
            (&["--continue"][..], "--continue"),
            (&["-s", "ses_x"][..], "-s"),
            (&["--session=ses_x"][..], "--session=ses_x"),
        ] {
            assert_eq!(
                untracking_arg(&args(given)),
                found(arg, UntrackingEffect::ChoosesConversation),
                "{given:?}"
            );
        }
        assert_eq!(
            untracking_arg(&args(&["--prompt", "hi"])),
            found("--prompt", UntrackingEffect::RunsWithoutScreen)
        );
        assert_eq!(
            untracking_arg(&args(&["--server", "http://h", "run", "x"])),
            found("run", UntrackingEffect::RunsWithoutScreen),
            "a subcommand after a flag's value"
        );
        assert_eq!(
            untracking_arg(&args(&["--standalone", "/work/run"])),
            None,
            "the folder to start in is not a subcommand"
        );
        assert_eq!(
            untracking_arg(&args(&["/work", "run"])),
            None,
            "only the first word that is not an option can be one"
        );
        assert_eq!(untracking_arg(&args(&["--auto"])), None);
    }

    fn content(
        existing: Option<&str>,
        cli_json: Option<&str>,
    ) -> Result<serde_json::Value, Unread> {
        cli_config_content(
            existing,
            cli_json,
            Path::new("/home/me/.config/opencode"),
            Path::new("/home/me/.config/dux/reporters/opencode"),
        )
        .map(|text| serde_json::from_str(&text).expect("JSON"))
    }

    #[test]
    fn the_variable_lists_the_persons_plugins_made_absolute_then_duxs() {
        let cli_json = r#"{
            // the person's own
            "plugins": ["./mine", ["../theirs", {"a": 1}], "some-package", "/abs/one",],
            "tabs": {"mode": "off"}
        }"#;
        assert_eq!(
            content(None, Some(cli_json)),
            Ok(serde_json::json!({
                "plugins": [
                    "/home/me/.config/opencode/mine",
                    ["/home/me/.config/opencode/../theirs", {"a": 1}],
                    "some-package",
                    "/abs/one",
                    "/home/me/.config/dux/reporters/opencode",
                ]
            })),
            "only the plugins list is passed: the rest of cli.json still applies"
        );
        assert_eq!(
            content(None, None),
            Ok(serde_json::json!({"plugins": ["/home/me/.config/dux/reporters/opencode"]}))
        );
    }

    #[test]
    fn an_existing_variable_keeps_its_keys_and_its_plugins() {
        let file = r#"{"plugins": ["./from-file"]}"#;
        assert_eq!(
            content(
                Some(r#"{"plugins": ["./as-written"], "tabs": {"mode": "off"}}"#),
                Some(file)
            ),
            Ok(serde_json::json!({
                "plugins": ["./as-written", "/home/me/.config/dux/reporters/opencode"],
                "tabs": {"mode": "off"}
            }))
        );
        assert_eq!(
            content(Some(r#"{"tabs": {"mode": "off"}}"#), Some(file)),
            Ok(serde_json::json!({
                "plugins": [
                    "/home/me/.config/opencode/from-file",
                    "/home/me/.config/dux/reporters/opencode",
                ],
                "tabs": {"mode": "off"}
            })),
            "a variable without plugins leaves cli.json's in force"
        );
    }

    #[test]
    fn a_broken_cli_json_or_variable_is_named_and_nothing_is_passed() {
        assert_eq!(content(None, Some("{\"plugins\": [")), Err(Unread::File));
        assert_eq!(
            content(None, Some("{\"plugins\": \"one\"}")),
            Err(Unread::File)
        );
        assert_eq!(content(Some("not json"), None), Err(Unread::Variable));
        assert_eq!(
            content(Some("{\"plugins\": [\"x\"]}"), Some("{broken")),
            Ok(serde_json::json!({
                "plugins": ["x", "/home/me/.config/dux/reporters/opencode"]
            })),
            "a variable with its own plugins never needs the file"
        );
    }

    /// A stand-in `opencode` that answers `api` as `body` says.
    fn stand_in(dir: &Path, body: &str) -> String {
        let path = dir.join("opencode");
        crate::conversation::test_scripts::write(&path, body);
        path.display().to_string()
    }

    #[test]
    fn the_existence_check_reads_found_not_found_an_error_and_silence() {
        let dir = tempfile::tempdir().expect("dir");
        let id = ConversationId::parse("ses_d854af984ffeUVp84sjuxNt8Fc").unwrap();
        let limit = Duration::from_millis(500);
        let ask = |body: &str| {
            conversation_exists(&stand_in(dir.path(), body), &[], &id, dir.path(), limit)
        };
        assert_eq!(
            ask("echo '{\"id\":\"ses_d854af984ffeUVp84sjuxNt8Fc\"}'\n"),
            Existence::Found
        );
        assert_eq!(
            ask(
                "echo '{\"_tag\":\"SessionNotFoundError\",\"message\":\"Session not found\"}'\n\
                 echo 'HTTP 404 Not Found' >&2\nexit 1\n"
            ),
            Existence::NotFound
        );
        assert_eq!(
            ask("echo 'connection refused' >&2\nexit 1\n"),
            Existence::Unknown
        );
        assert_eq!(ask("sleep 5\n"), Existence::Unknown);
    }

    #[test]
    fn the_existence_check_asks_the_server_the_person_names() {
        let dir = tempfile::tempdir().expect("dir");
        let id = ConversationId::parse("ses_d854af984ffeUVp84sjuxNt8Fc").unwrap();
        let seen = dir.path().join("seen");
        let command = stand_in(
            dir.path(),
            &format!("printf '%s\\n' \"$@\" > '{}'\n", seen.display()),
        );
        let person = args(&["--auto", "--server", "http://h:1", "--standalone"]);
        conversation_exists(&command, &person, &id, dir.path(), Duration::from_secs(5));
        assert_eq!(
            std::fs::read_to_string(&seen).expect("ran"),
            format!("api\nGET\n/api/session/{id}\n--server\nhttp://h:1\n--standalone\n")
        );
    }
}
