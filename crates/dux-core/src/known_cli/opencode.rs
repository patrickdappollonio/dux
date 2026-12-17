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

use super::KnownCli;
use super::interface::{
    Cli, Conversations, FromBefore, MissingReopen, OwnBlock, OwnRecord, ShippedProvider,
    ToldStatus, UpdateSwitch,
};
use crate::config::WebDragDropPaste;
use crate::conversation::{
    ArgNames, ConversationId, LaunchPreparation, MissingWording, TabStart, UntrackingArg, Version,
};

/// The option that names the conversation, to make or to open.
const SESSION_OPTION: &str = "--session";

/// The update switch: `OpenCode` does not update itself inside dux.
const NO_UPDATE: (&str, &str) = ("OPENCODE_DISABLE_AUTOUPDATE", "true");

/// The variable that carries the person's `cli.json` settings for one process.
/// A `plugins` list in it replaces the one in `cli.json`.
const CONFIG_VARIABLE: &str = "OPENCODE_CLI_CONFIG_CONTENT";

/// The variable that moves `OpenCode`'s config folder.
const CONFIG_DIR_VARIABLE: &str = "OPENCODE_CONFIG_DIR";

/// The plugin's folder inside dux's reporters folder.
const PLUGIN_FOLDER: &str = "opencode";

/// The plugin, which runs inside `OpenCode`.
const PLUGIN: crate::conversation::launcher::ReporterFile<'static> =
    crate::conversation::launcher::ReporterFile {
        path: "tui.ts",
        text: include_bytes!("opencode_tui.ts"),
        mode: crate::file_modes::PRIVATE_FILE_MODE,
    };

/// How long dux waits for `OpenCode` to say whether a conversation exists.
const EXISTENCE_LIMIT: Duration = Duration::from_secs(5);

/// How long the end of a turn lasts before it counts as finished: longer than the
/// idle moment, seen to last some milliseconds, between a subagent's end and its parent waking.
const TURN_END_SETTLE: Duration = Duration::from_millis(300);

/// The `_tag` of `OpenCode`'s answer for a conversation that does not exist.
const NOT_FOUND: &str = "SessionNotFoundError";

/// The person's arguments that choose the conversation.
const CHOOSES_CONVERSATION: ArgNames = ArgNames {
    long: &["--continue", "--session"],
    short: &['c', 's'],
};

/// The person's arguments that run `OpenCode` without a screen.
const RUNS_WITHOUT_SCREEN: ArgNames = ArgNames {
    long: &["--prompt"],
    short: &[],
};

/// The root options that take a value as the next word.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "--server",
    "--session",
    "-s",
    "--prompt",
    "--completions",
    "--log-level",
];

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
    "mcp",
    "plugin",
    "models",
    "stats",
    "mini",
    "run",
    "session",
    "service",
    "reload",
    "machine",
    "pair",
    "serve",
];

/// The options that pick the server `OpenCode` talks to.
const SERVER_OPTION: &str = "--server";
const STANDALONE_OPTION: &str = "--standalone";

/// [`CONFIG_VARIABLE`] for a launch, after writing dux's plugin into the reporters
/// folder under `home`; the error is what the person is told when it cannot be passed.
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
        crate::conversation::launcher::ensure_reporter_folder(&home, PLUGIN_FOLDER, &[PLUGIN])
            .map_err(|refused| {
                not_followed(
                    crate::prose::Prose::new()
                        .text("OpenCode starts without dux's plugin, because ")
                        .text(refused.to_string())
                        .text("."),
                )
            })?;
    let launch_home = lookup("HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.clone(), PathBuf::from);
    let config_dir = config_dir(lookup, &launch_home);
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
        Unread::Folder => not_followed(
            crate::prose::Prose::new()
                .text(
                    "OpenCode starts without dux's plugin, because the path of its plugin folder ",
                )
                .name(plugin_dir.display().to_string())
                .text(" is not text OpenCode can read."),
        ),
    })
}

/// `OpenCode`'s config folder: [`CONFIG_DIR_VARIABLE`], else `opencode` in the
/// XDG config folder, on every system, `home` being the launch's home folder.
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
    /// The path of dux's plugin folder.
    Folder,
}

/// The text of [`CONFIG_VARIABLE`] for one launch: its own keys, and a `plugins` list of
/// the person's (the variable's, else `cli.json`'s with relative paths made absolute), then dux's.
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
    let ours = serde_json::Value::String(plugin_dir.to_str().ok_or(Unread::Folder)?.to_string());
    if !plugins.contains(&ours) {
        plugins.push(ours);
    }
    settings.insert("plugins".to_string(), serde_json::Value::Array(plugins));
    Ok(serde_json::Value::Object(settings).to_string())
}

/// A plugin entry with a path written as `./…` or `../…` made absolute from
/// `config_dir`, alone or first in a `[path, options]` pair; any other is kept.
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

/// Ask `command` through its own `api` whether `id` exists, on the server the person's `args` name,
/// within `limit`; runs with exactly the launch's `environment`, which decides where it looks.
fn conversation_exists(
    command: &str,
    person_args: &[String],
    id: &ConversationId,
    cwd: &Path,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
    limit: Duration,
) -> Existence {
    #[cfg(any(test, feature = "test-support"))]
    if !crate::test_provider::is_test_stand_in(Path::new(command)) {
        return Existence::Unknown;
    }
    let mut asking = std::process::Command::new(command);
    asking
        .args(["api", "GET", &format!("/api/session/{id}")])
        .args(server_args(person_args))
        .current_dir(cwd)
        .env_clear()
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .stdin(std::process::Stdio::null());
    match run_command_with_timeout(
        asking,
        ChildGroup::New,
        limit,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        command,
    ) {
        CommandOutcome::Completed(output) if output.status.success() => Existence::Found,
        CommandOutcome::Completed(output) if says_not_found(&output.stdout) => Existence::NotFound,
        CommandOutcome::Completed(_)
        | CommandOutcome::TimedOut
        | CommandOutcome::Failed(_)
        | CommandOutcome::NotFound(_) => Existence::Unknown,
    }
}

/// Whether `stdout` holds `OpenCode`'s own answer for a conversation that does
/// not exist: a JSON object whose `_tag` is [`NOT_FOUND`].
fn says_not_found(stdout: &[u8]) -> bool {
    String::from_utf8_lossy(stdout).lines().any(|line| {
        json_object(line).is_some_and(|answer| {
            answer.get("_tag").and_then(serde_json::Value::as_str) == Some(NOT_FOUND)
        })
    })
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

/// `OpenCode`.
#[derive(Debug)]
pub(super) struct OpenCode;

/// `OpenCode`, as one of the CLIs dux knows.
pub const CLI: KnownCli = KnownCli::new(&OpenCode);

impl Cli for OpenCode {
    fn name(&self) -> &'static str {
        "opencode"
    }

    fn display_name(&self) -> &'static str {
        "OpenCode"
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["OPENCODE_*"]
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
            resume_wait_timeout_ms: Some(3_000),
            install_hint: Some("curl -fsSL https://opencode.ai/install | bash"),
            // Measured: strips quote characters and never splits on a space.
            web_dragdrop_paste: WebDragDropPaste::Bare,
            own_block: OwnBlock::UnsetFilledIn,
        })
    }

    fn launch_variables(&self, secret: &str) -> Vec<(String, String)> {
        vec![
            (NO_UPDATE.0.to_string(), NO_UPDATE.1.to_string()),
            (
                crate::conversation::report::TOKEN_VARIABLE.to_string(),
                secret.to_string(),
            ),
        ]
    }

    /// Asks whether the conversation a reopen names exists and passes the plugin,
    /// with `launch_env` over what the launch inherits.
    fn prepare_launch(
        &self,
        request: &mut AgentLaunchRequest,
        launch_env: &[(String, String)],
    ) -> LaunchPreparation {
        let args = request.plan.launch_args(&request.provider_config);
        let cwd = Path::new(request.session.directory());
        let environment = crate::pty::launch_environment(
            cwd,
            launch_env,
            &request.identity,
            Some(&request.agent_environment),
        );
        let lookup = |name: &str| crate::conversation::environment_text(&environment, name);
        if let TabStart::Reopen(id) = &request.plan.start {
            let existence = conversation_exists(
                &request.provider_config.command,
                &request.provider_config.args,
                id,
                cwd,
                &environment,
                EXISTENCE_LIMIT,
            );
            crate::logger::debug(&format!(
                "asked OpenCode whether conversation {id} of tab {} exists: {existence:?}",
                request.tab_id
            ));
            if existence == Existence::NotFound {
                return LaunchPreparation {
                    missing: Some(MissingWording::Gone),
                    ..LaunchPreparation::with_args(args)
                };
            }
        }
        match plugin_variable(crate::conversation::launcher::launch_home(), &lookup) {
            Ok(value) => LaunchPreparation {
                env: vec![(CONFIG_VARIABLE.to_string(), value)],
                ..LaunchPreparation::with_args(args)
            },
            Err(why) => {
                crate::logger::warn(&format!(
                    "tab {} starts OpenCode without dux's plugin: {}",
                    request.tab_id,
                    why.plain()
                ));
                LaunchPreparation {
                    warning: Some(why),
                    ..LaunchPreparation::with_args(args)
                }
            }
        }
    }

    fn conversations(&self) -> Option<&dyn Conversations> {
        Some(self)
    }

    /// Its records are of every conversation open in the folder, and the record
    /// without an id sums them up.
    fn own_record(&self) -> OwnRecord {
        OwnRecord::Conversation
    }

    /// Its record cannot tell a finished turn from an interrupted or failed one;
    /// dux's plugin can.
    fn told_status(&self) -> ToldStatus {
        ToldStatus::BeforeRecords
    }

    fn turn_end_settles_in(&self) -> Duration {
        TURN_END_SETTLE
    }

    /// Lines its plugin printed under `node`, signed with 32 `x`s.
    #[cfg(test)]
    fn samples(&self) -> super::interface::Samples {
        use super::interface::{ReportSample, Samples, Sent};
        use crate::conversation::report::TurnStatus;
        let line = |text: &str| Sent::Terminal {
            text: text.to_string(),
            secret: "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        };
        Samples {
            reports: vec![
                ReportSample::used(
                    line("DUX1 opencode 817838 1797493519100 child 1 ab5cabfc1c30ff49b7d2e869f3567051"), "child"),
                ReportSample::nothing_open(line(
                    "DUX1 opencode 817838 1797493519400 - 0 8bdddac2a39bfa25423bd051d5e7db68",
                )),
                ReportSample::used(
                    line("DUX1 opencode 817683 1797493516544 root 1 status=idle 6c49b5c9906392ba40146bd028772e1c"), "root")
                .saying(TurnStatus::Idle),
                ReportSample::used(
                    line("DUX1 opencode 817683 1797493516846 root 1 status=working 3fa06255a2241d78453e87cdb072d8df"), "root")
                .saying(TurnStatus::Working),
                ReportSample::used(
                    line("DUX1 opencode 817683 1797493517047 root 1 status=permission 8ba025434af33cd579449a0dd8842069"), "root")
                .saying(TurnStatus::Permission),
                ReportSample::used(
                    line("DUX1 opencode 817683 1797493517548 root 1 status=finished e976e4f14b24718a1514876e0ca3f160"), "root")
                .saying(TurnStatus::Finished),
            ],
            reporters: Some(|home| {
                crate::conversation::launcher::ensure_reporter_folder(home, PLUGIN_FOLDER, &[PLUGIN])
            }),
            ..Samples::version("opencode v2.4.4", "2.4.4")
        }
    }
}

impl Conversations for OpenCode {
    fn first_version(&self) -> Version {
        Version::new(&[2, 4, 4])
    }

    fn create_args(&self, id: Option<&ConversationId>) -> Vec<String> {
        id.map_or_else(Vec::new, |id| self.reopen_args(id))
    }

    fn reopen_args(&self, id: &ConversationId) -> Vec<String> {
        vec![SESSION_OPTION.to_string(), id.as_str().to_string()]
    }

    fn untracking_arg(&self, args: &[String]) -> Option<UntrackingArg> {
        crate::conversation::first_untracking_arg_or_subcommand(
            args,
            &CHOOSES_CONVERSATION,
            &RUNS_WITHOUT_SCREEN,
            OPTIONS_WITH_VALUE,
            SUBCOMMANDS,
        )
    }

    fn agent_from_before(&self) -> FromBefore {
        FromBefore::Continues
    }

    /// A new id in `OpenCode`'s own shape: `ses_`, 12 hex digits made from the time
    /// so a newer one sorts first, and 14 random letters and digits.
    fn new_id(&self) -> Option<ConversationId> {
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
        getrandom::fill(&mut raw)
            .expect("Linux and macOS always give randomness to a process that asks");
        let random: String = raw
            .iter()
            .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
            .collect();
        ConversationId::parse(&format!("ses_{time:012x}{random}"))
    }

    fn plain_continue(&self) -> &'static [&'static [&'static str]] {
        &[&["-c"]]
    }

    /// For a conversation that is gone, `OpenCode` opens its home screen, so the
    /// plugin's first report does not name the conversation asked for.
    fn missing_reopen(&self) -> MissingReopen {
        MissingReopen::StaysOpen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{UntrackingArg, UntrackingEffect};

    /// What a person sees of `OpenCode` that no other test reads.
    #[test]
    fn opencodes_name_version_and_plain_continue_are_as_shipped() {
        assert_eq!(CLI.display_name(), "OpenCode");
        assert_eq!(CLI.first_tracked_version(), Version::parse("2.4.4"));
        assert_eq!(CLI.plain_continue_args(), [["-c"]]);
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn ids_have_opencodes_shape_and_ten_thousand_are_all_different() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            let id = OpenCode.new_id().expect("OpenCode takes dux's id");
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
        let older = OpenCode.new_id().expect("OpenCode takes dux's id");
        std::thread::sleep(Duration::from_millis(2));
        let newer = OpenCode.new_id().expect("OpenCode takes dux's id");
        assert!(
            newer.as_str()[..16] < older.as_str()[..16],
            "{newer} {older}"
        );
    }

    #[test]
    fn creating_and_reopening_name_the_conversation_and_keep_updates_off() {
        let id = ConversationId::parse("ses_d854af984ffeUVp84sjuxNt8Fc").unwrap();
        assert_eq!(
            OpenCode.create_args(Some(&id)),
            args(&["--session", id.as_str()])
        );
        assert_eq!(OpenCode.reopen_args(&id), args(&["--session", id.as_str()]));
        assert_eq!(
            OpenCode.resume_command_args(&id),
            args(&["--session", id.as_str()])
        );
        let variables = OpenCode.launch_variables("secret");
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
                OpenCode.untracking_arg(&args(given)),
                found(arg, UntrackingEffect::ChoosesConversation),
                "{given:?}"
            );
        }
        assert_eq!(
            OpenCode.untracking_arg(&args(&["--prompt", "hi"])),
            found("--prompt", UntrackingEffect::RunsWithoutScreen)
        );
        assert_eq!(
            OpenCode.untracking_arg(&args(&["--server", "http://h", "run", "x"])),
            found("run", UntrackingEffect::RunsWithoutScreen),
            "a subcommand after a flag's value"
        );
        assert_eq!(
            OpenCode.untracking_arg(&args(&["--standalone", "/work/run"])),
            None,
            "the folder to start in is not a subcommand"
        );
        assert_eq!(
            OpenCode.untracking_arg(&args(&["/work", "run"])),
            None,
            "only the first word that is not an option can be one"
        );
        assert_eq!(OpenCode.untracking_arg(&args(&["--auto"])), None);
    }

    #[test]
    fn the_subcommands_and_valued_options_are_those_of_the_installed_opencode() {
        assert_eq!(
            OpenCode.untracking_arg(&args(&["reload"])),
            Some(UntrackingArg {
                arg: "reload".to_string(),
                effect: UntrackingEffect::RunsWithoutScreen,
            })
        );
        assert_eq!(
            OpenCode.untracking_arg(&args(&["login"])),
            None,
            "a folder to start in"
        );
        assert_eq!(
            OpenCode.untracking_arg(&args(&["--log-level", "debug"])),
            None,
            "the level's value is not the debug subcommand"
        );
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

    #[test]
    fn cli_json_is_read_from_the_folder_the_launchs_variables_give_opencode() {
        let dux_home = tempfile::tempdir().expect("dux home");
        let launch_home = tempfile::tempdir().expect("launch home");
        let moved = tempfile::tempdir().expect("moved config");
        let write = |dir: &Path, plugin: &str| {
            std::fs::create_dir_all(dir).expect("config folder");
            std::fs::write(
                dir.join("cli.json"),
                format!("{{\"plugins\": [\"{plugin}\"]}}"),
            )
            .expect("cli.json");
        };
        write(&dux_home.path().join(".config/opencode"), "/from-dux-home");
        write(
            &launch_home.path().join(".config/opencode"),
            "/from-launch-home",
        );
        write(&moved.path().join("opencode"), "/from-xdg");
        let plugins = |variables: &[(&str, &Path)]| {
            let lookup = |name: &str| {
                variables
                    .iter()
                    .find(|(set, _)| *set == name)
                    .map(|(_, value)| value.display().to_string())
            };
            let text =
                plugin_variable(Some(dux_home.path().to_path_buf()), &lookup).expect("passed");
            let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            value["plugins"][0].clone()
        };
        assert_eq!(
            plugins(&[("HOME", launch_home.path())]),
            "/from-launch-home"
        );
        assert_eq!(
            plugins(&[
                ("HOME", launch_home.path()),
                ("XDG_CONFIG_HOME", moved.path())
            ]),
            "/from-xdg"
        );
    }

    /// Runs the plugin under `node` with a context whose session data is
    /// `data`, shows the session `child`, then the home screen, and prints
    /// what each line reported.
    const PLUGIN_HARNESS: &str = r#"
const plugin = (await import(process.argv[2])).default
const write = process.stdout.write.bind(process.stdout)
const shown = []
process.stdout.write = (text) => {
  const report = /DUX1 opencode \d+ \d+ (\S+ \d) /.exec(String(text))
  if (report) shown.push(report[1])
  return true
}
process.env.DUX_REPORT_TOKEN = "x".repeat(32)
const data = {
  none: undefined,
  "get only": { session: { get: () => ({}) } },
  "root only": { session: { root: (id) => id } },
  both: { session: { get: () => ({}), root: (id) => id } },
}[process.argv[3]]
let route = { type: "session", sessionID: "child" }
await plugin.setup({ ui: { router: { current: () => route } }, data })
await new Promise((done) => setTimeout(done, 250))
route = { type: "home" }
await new Promise((done) => setTimeout(done, 250))
write(JSON.stringify(shown))
process.exit(0)
"#;

    /// What the plugin reports under `node` when `OpenCode` offers it the
    /// session data `data` names.
    fn plugin_reports(data: &str) -> Vec<String> {
        let dir = tempfile::tempdir().expect("dir");
        let plugin = dir.path().join("tui.mjs");
        std::fs::write(&plugin, PLUGIN.text).expect("plugin");
        let harness = dir.path().join("harness.mjs");
        std::fs::write(&harness, PLUGIN_HARNESS).expect("harness");
        let out = std::process::Command::new("node")
            .arg(&harness)
            .arg(&plugin)
            .arg(data)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("node runs the plugin; it is needed to build dux's web UI");
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).expect("the reports")
    }

    #[test]
    fn without_the_session_data_that_tells_a_subagent_from_its_parent_the_plugin_reports_no_session()
     {
        for data in ["none", "get only", "root only"] {
            assert_eq!(plugin_reports(data), ["- 0"], "{data}");
        }
        assert_eq!(plugin_reports("both"), ["child 1", "- 0"]);
    }

    /// Runs the plugin under `node` on a conversation `root` with one subagent
    /// `child`, moves them through a turn's moments, and prints every line the
    /// plugin wrote.
    const STATUS_HARNESS: &str = r#"
const plugin = (await import(process.argv[2])).default
const write = process.stdout.write.bind(process.stdout)
const lines = []
process.stdout.write = (text) => {
  const line = /\x1b\]1;(.*)\x07/.exec(String(text))
  if (line) lines.push(line[1])
  return true
}
process.env.DUX_REPORT_TOKEN = "x".repeat(32)
let listener = () => {}
const state = { status: { root: "idle", child: "idle" }, permission: [], form: [], jobs: [] }
const data = {
  listen: (heard) => { listener = heard },
  session: {
    get: (id) => (id === "child" ? { parentID: "root" } : {}),
    root: () => "root",
    family: () => ["child"],
    status: (id) => state.status[id],
    permission: { list: (id) => (id === "child" ? state.permission : []) },
    form: { list: () => state.form },
    pending: { list: () => [] },
  },
  job: { list: () => state.jobs },
}
const event = (type, sessionID) => listener({ details: { type, data: { sessionID } } })
await plugin.setup({ ui: { router: { current: () => ({ type: "session", sessionID: "root" }) } }, data })
const steps = [
  () => {},
  () => { state.status.root = "running" },
  () => { state.permission = [{}] },
  () => { state.permission = []; state.form = [{}] },
  () => { state.form = []; state.status.root = "idle"; event("session.execution.succeeded", "root") },
  () => { event("session.execution.started", "root"); state.status.child = "running" },
  () => { state.status.child = "idle"; event("session.execution.interrupted", "root") },
  () => { event("session.execution.failed", "root") },
  () => { state.jobs = [{}] },
  () => { state.jobs = []; event("session.execution.succeeded", "child") },
]
for (const step of steps) {
  step()
  await new Promise((done) => setTimeout(done, 250))
}
write(JSON.stringify(lines))
process.exit(0)
"#;

    #[test]
    fn the_plugins_lines_say_the_status_of_the_conversation_and_its_subagents_and_read_back() {
        let dir = tempfile::tempdir().expect("dir");
        let plugin = dir.path().join("tui.mjs");
        std::fs::write(&plugin, PLUGIN.text).expect("plugin");
        let harness = dir.path().join("harness.mjs");
        std::fs::write(&harness, STATUS_HARNESS).expect("harness");
        let out = std::process::Command::new("node")
            .arg(&harness)
            .arg(&plugin)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("node runs the plugin; it is needed to build dux's web UI");
        assert!(out.status.success(), "{out:?}");
        let lines: Vec<String> = serde_json::from_slice(&out.stdout).expect("the lines");
        let statuses: Vec<_> = lines
            .iter()
            .map(|line| {
                let read = crate::conversation::report::read_signed_line(
                    line.as_bytes(),
                    &"x".repeat(32),
                    CLI,
                )
                .unwrap_or_else(|fault| panic!("{line}: {fault}"));
                read.status
                    .map(crate::conversation::report::TurnStatus::word)
            })
            .collect();
        assert_eq!(
            statuses,
            [
                "idle",
                "working",
                "permission",
                "question",
                "finished",
                "working",
                "interrupted",
                "failed",
                "working",
                "failed"
            ]
            .map(Some),
            "a subagent's own end is not the conversation's"
        );
    }

    #[test]
    fn the_plugin_imports_nothing_at_its_top_that_a_later_opencode_could_refuse() {
        let source = std::str::from_utf8(PLUGIN.text).expect("text");
        assert!(
            !source
                .lines()
                .any(|line| line.trim_start().starts_with("import ")),
            "a failed import shows a notice on the person's screen"
        );
        assert!(!source.contains("@opencode"));
    }

    #[test]
    fn a_plugin_folder_whose_path_is_not_text_is_named_as_the_folder() {
        use std::os::unix::ffi::OsStrExt;
        let folder = Path::new(std::ffi::OsStr::from_bytes(
            b"/home/m\xffe/reporters/opencode",
        ));
        assert_eq!(
            cli_config_content(None, None, Path::new("/home/me/.config/opencode"), folder),
            Err(Unread::Folder)
        );
    }

    /// The variables a test's stand-in runs with: a `PATH` to find its tools.
    fn test_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        std::env::var_os("PATH")
            .map(|path| ("PATH".into(), path))
            .into_iter()
            .collect()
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
        let environment = test_environment();
        let ask = |body: &str| {
            conversation_exists(
                &stand_in(dir.path(), body),
                &[],
                &id,
                dir.path(),
                &environment,
                limit,
            )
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
        assert_eq!(
            ask("echo 'Error: proxy answered SessionNotFoundError' >&2\nexit 1\n"),
            Existence::Unknown,
            "only OpenCode's own answer counts"
        );
        assert_eq!(
            ask("echo '{\"_tag\":\"SessionNotFoundError\"}'\n"),
            Existence::Found,
            "a request that succeeded found it"
        );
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
        conversation_exists(
            &command,
            &person,
            &id,
            dir.path(),
            &test_environment(),
            Duration::from_secs(5),
        );
        assert_eq!(
            std::fs::read_to_string(&seen).expect("ran"),
            format!("api\nGET\n/api/session/{id}\n--server\nhttp://h:1\n--standalone\n")
        );
    }
}
