//! Which known CLI a provider's command runs, and its version.
//!
//! The file name of `command`, as written and without following links, says whether
//! to ask at all: a command named after a known CLI, or a name Grok installs itself
//! under, is run once with `--version` and its answer decides. A command with any
//! other name is never run, because a program that ignores `--version` would start
//! working. A `cli` setting names the CLI behind a wrapper, which is asked the same way.
//!
//! The check gets the variables the CLI's agents get under `[agent_environment]`, the global
//! `[env]` laid over them, and the switches that keep it from updating, and nothing else
//! dux inherited. A project's own `env` is not part of it.
//!
//! Answers are kept for the life of the process by resolved path, size, modification
//! time and the variables the check got, so an update or a change of
//! `[agent_environment]` or `[env]` is asked about again; callers asking about one file while its
//! check runs share the answer. A failed or timed-out check is kept only for
//! [`RETRY_AFTER`], or [`LOOK_RETRY_AFTER`] for the periodic look: callers within it
//! get "no answer" at once and the first after it asks again. A check writes to
//! `dux.log` only when its outcome differs from the last one logged.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::{CliIdentity, Version};

use crate::agent_environment::AgentEnvironment;
use crate::bounded_command::{ChildGroup, CommandOutcome, run_command_with_timeout};
use crate::known_cli::{KnownCli, UPDATE_SWITCH_VARIABLES};

/// How long a CLI may take to answer `--version`.
pub(crate) const CHECK_LIMIT: Duration = Duration::from_secs(10);

/// How long a failed or timed-out check stands before the next caller asks again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long a failed or timed-out check stands before the periodic look asks again,
/// so a CLI that keeps failing is not run every few seconds; a launch asks after [`RETRY_AFTER`].
const LOOK_RETRY_AFTER: Duration = Duration::from_secs(600);

/// What dux knows about the CLI behind a provider's command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recognition {
    /// Neither the command's name nor a `cli` setting names a known CLI, so the
    /// command was not run.
    NotKnown,
    /// The command was asked and gave no answer dux understands, or could not
    /// be found or run.
    Unanswered,
    /// The command is this CLI at this version.
    Known(CliIdentity),
}

impl Recognition {
    /// The CLI and version, when the command answered as a known CLI.
    pub fn identity(&self) -> Option<&CliIdentity> {
        match self {
            Self::Known(identity) => Some(identity),
            Self::NotKnown | Self::Unanswered => None,
        }
    }
}

/// The CLI a command's file name stands for, without running it. `cursor-agent`
/// and `agent-host` are names Grok installs itself under.
fn cli_named(command: &str) -> Option<KnownCli> {
    let name = Path::new(command).file_name()?.to_str()?;
    match name {
        "cursor-agent" | "agent-host" => Some(crate::known_cli::grok::CLI),
        other => KnownCli::by_name(other),
    }
}

/// The CLI a provider stands for by name alone: the `cli` setting, else the
/// command's file name. Nothing is run, so it is safe on any thread.
pub fn named_cli(command: &str, cli: Option<&str>) -> Option<KnownCli> {
    match cli.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => KnownCli::by_name(value),
        None => cli_named(command.trim()),
    }
}

/// Which CLI `command` runs, asked with what `allowed` lets its agents inherit; a `cli`
/// setting naming no known CLI means it is never run. Blocks up to the check's time
/// limit on a file's first check: call it from a worker.
pub fn recognise(
    command: &str,
    cli: Option<&str>,
    allowed: &AgentEnvironment,
    global_env: &BTreeMap<String, String>,
) -> Recognition {
    let environment = check_environment(allowed, std::env::vars_os(), &global_env_of(global_env));
    recognise_at(command, cli, &environment, Instant::now(), RETRY_AFTER)
}

/// [`recognise`] for the periodic background look, which asks a failed check
/// again only after [`LOOK_RETRY_AFTER`].
pub fn recognise_in_look(
    command: &str,
    cli: Option<&str>,
    allowed: &AgentEnvironment,
    global_env: &BTreeMap<String, String>,
) -> Recognition {
    let environment = check_environment(allowed, std::env::vars_os(), &global_env_of(global_env));
    recognise_at(command, cli, &environment, Instant::now(), LOOK_RETRY_AFTER)
}

/// The global `[env]` as a launch resolves it, without a project's. One that cannot be
/// resolved gives nothing: the check runs without it, and the launch says why it is refused.
fn global_env_of(global_env: &BTreeMap<String, String>) -> Vec<(String, String)> {
    crate::config::resolve_agent_env(global_env, &BTreeMap::new()).unwrap_or_default()
}

/// The whole environment of a check: what `allowed` keeps of `inherited`, without the marks
/// a launch drops, then the resolved global `[env]` over it, then the update switches over both.
fn check_environment(
    allowed: &AgentEnvironment,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    global_env: &[(String, String)],
) -> Vec<(OsString, OsString)> {
    let inherited: Vec<(OsString, OsString)> = inherited.into_iter().collect();
    let marks = super::marks_to_remove(inherited.iter().filter_map(|(name, _)| name.to_str()));
    let mut environment: Vec<(OsString, OsString)> = inherited
        .into_iter()
        .filter(|(name, _)| {
            allowed.allows(name) && !marks.iter().any(|mark| name.as_os_str() == mark.as_str())
        })
        .collect();
    let laid_over = global_env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()));
    for (name, value) in laid_over.chain(UPDATE_SWITCH_VARIABLES.iter().copied()) {
        environment.retain(|(held, _)| held.as_os_str() != name);
        environment.push((OsString::from(name), OsString::from(value)));
    }
    environment
}

/// [`recognise`] at the instant `now` with `environment`, where a failed check is asked
/// again once `retry_after` has passed since it failed.
fn recognise_at(
    command: &str,
    cli: Option<&str>,
    environment: &[(OsString, OsString)],
    now: Instant,
    retry_after: Duration,
) -> Recognition {
    let Some(expected) = named_cli(command, cli) else {
        return Recognition::NotKnown;
    };
    let named_by = if cli.is_some_and(|value| !value.trim().is_empty()) {
        NamedBy::Setting
    } else {
        NamedBy::FileName
    };
    let Some(path) = crate::config::find_executable(command.trim()) else {
        return Recognition::Unanswered;
    };
    let Ok(metadata) = std::fs::metadata(&path) else {
        return Recognition::Unanswered;
    };
    let key = CheckKey {
        path,
        len: metadata.len(),
        modified: metadata.modified().ok(),
        expected,
        named_by,
        environment: environment.to_vec(),
    };
    match answer_for(&key, now, retry_after) {
        Some(identity) => Recognition::Known(identity),
        None => Recognition::Unanswered,
    }
}

/// One file asked about one way.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CheckKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    /// The CLI the name or the `cli` setting stands for.
    expected: KnownCli,
    /// Where `expected` came from.
    named_by: NamedBy,
    /// Every variable the check runs with.
    environment: Vec<(OsString, OsString)>,
}

/// What named the CLI a command is expected to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NamedBy {
    /// Its file name; the answer decides which CLI it is.
    FileName,
    /// The provider's `cli` setting, which the answer cannot overrule.
    Setting,
}

/// A check that is running, or its answer.
#[derive(Clone)]
enum Slot {
    Running,
    Done {
        answer: Option<CliIdentity>,
        /// When a failed check failed; `None` for one that answered.
        failed_at: Option<Instant>,
    },
}

/// How a check ended.
enum Asked {
    /// The CLI answered, with an identity dux understands or without one.
    Answered(Option<CliIdentity>),
    /// It timed out, exited with a failure or could not be run.
    Failed,
}

/// Every check of this process, with the signal that one has ended.
static CHECKS: LazyLock<(Mutex<HashMap<CheckKey, Slot>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

/// The answer for `key`: a kept one, the one a running check gives, or a new
/// check's. A failed check older than `retry_after` at `now` is asked again.
fn answer_for(key: &CheckKey, now: Instant, retry_after: Duration) -> Option<CliIdentity> {
    let (checks, ended) = &*CHECKS;
    let mut map = checks.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        match map.get(key) {
            Some(Slot::Done { answer, failed_at })
                if failed_at.is_none_or(|failed_at| now < failed_at + retry_after) =>
            {
                return answer.clone();
            }
            Some(Slot::Running) => {
                map = ended.wait(map).unwrap_or_else(PoisonError::into_inner);
            }
            Some(Slot::Done { .. }) | None => {
                map.insert(key.clone(), Slot::Running);
                break;
            }
        }
    }
    drop(map);
    let mut running = RunningCheck {
        key,
        asked: Asked::Failed,
    };
    running.asked = ask(key);
    match &running.asked {
        Asked::Answered(answer) => answer.clone(),
        Asked::Failed => None,
    }
}

/// Records a check's answer when it ends, and a failure when it panics, so
/// nobody waits on it forever.
struct RunningCheck<'a> {
    key: &'a CheckKey,
    asked: Asked,
}

impl Drop for RunningCheck<'_> {
    fn drop(&mut self) {
        let (checks, ended) = &*CHECKS;
        let (answer, failed_at) = match std::mem::replace(&mut self.asked, Asked::Failed) {
            Asked::Answered(answer) => (answer, None),
            Asked::Failed => (None, Some(Instant::now())),
        };
        checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.key.clone(), Slot::Done { answer, failed_at });
        ended.notify_all();
    }
}

/// Run the file with `--version` and read its answer.
fn ask(key: &CheckKey) -> Asked {
    #[cfg(any(test, feature = "test-support"))]
    if !crate::test_provider::is_test_stand_in(&key.path) {
        crate::logger::warn(&format!(
            "test guard: did not ask {} for its version, which is outside the temporary folder",
            key.path.display()
        ));
        return Asked::Failed;
    }
    let mut command = Command::new(&key.path);
    command.args(key.expected.update_switch_args());
    command.arg("--version");
    command.env_clear();
    command.envs(key.environment.iter().map(|(name, value)| (name, value)));
    let outcome = run_command_with_timeout(
        command,
        ChildGroup::New,
        CHECK_LIMIT,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        &key.path.display().to_string(),
    );
    let shown = key.path.display();
    let asked = match outcome {
        CommandOutcome::Completed(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let answer = read_answer(&text, key.expected, key.named_by);
            if answer.is_none() {
                let first = text.lines().map(str::trim).find(|line| !line.is_empty());
                log_outcome(
                    &key.path,
                    crate::logger::info,
                    format!(
                        "{shown} answered --version with {:?}, which names no CLI dux knows; \
                         it runs as configured",
                        first.unwrap_or("")
                    ),
                );
            }
            Asked::Answered(answer)
        }
        CommandOutcome::Completed(output) => {
            log_outcome(
                &key.path,
                crate::logger::info,
                format!(
                    "{shown} --version exited with {}; it runs as configured",
                    output.status
                ),
            );
            Asked::Failed
        }
        CommandOutcome::TimedOut => {
            log_outcome(
                &key.path,
                crate::logger::warn,
                format!(
                    "{shown} did not answer --version within {} seconds; it runs as configured",
                    CHECK_LIMIT.as_secs()
                ),
            );
            Asked::Failed
        }
        CommandOutcome::Failed(reason) | CommandOutcome::NotFound(reason) => {
            log_outcome(
                &key.path,
                crate::logger::info,
                format!("could not ask {shown} for its version: {reason}; it runs as configured"),
            );
            Asked::Failed
        }
    };
    if let Asked::Answered(Some(identity)) = &asked {
        log_outcome(
            &key.path,
            crate::logger::info,
            format!(
                "{shown} is {} {}",
                identity.cli.display_name(),
                identity.version
            ),
        );
    }
    asked
}

/// The last line each file's check wrote to `dux.log`.
static LAST_LOGGED: LazyLock<Mutex<HashMap<PathBuf, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Write `message` with `log` unless it is the line this file's check wrote last,
/// so a CLI that keeps failing the same way is logged once.
fn log_outcome(path: &Path, log: fn(&str), message: String) {
    let mut last = LAST_LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if last.get(path) != Some(&message) {
        log(&message);
        last.insert(path.to_path_buf(), message);
    }
}

/// The CLI and version in a `--version` answer: each CLI's names it, except agy's bare number,
/// taken as agy's for a command named `agy`. With a `cli` setting it gives the version only.
fn read_answer(text: &str, expected: KnownCli, named_by: NamedBy) -> Option<CliIdentity> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let version_in = |words: &[&str]| words.iter().find_map(|word| Version::parse(word));
    if named_by == NamedBy::Setting {
        return Some(CliIdentity {
            cli: expected,
            version: version_in(&words)?,
        });
    }
    let (cli, version) = match words.as_slice() {
        [version, rest @ ..] if rest.join(" ").starts_with("(Claude Code)") => {
            (crate::known_cli::claude::CLI, Version::parse(version)?)
        }
        ["codex-cli", version, ..] => (crate::known_cli::codex::CLI, Version::parse(version)?),
        ["opencode", version, ..] => (crate::known_cli::opencode::CLI, Version::parse(version)?),
        ["grok", version, ..] => (crate::known_cli::grok::CLI, Version::parse(version)?),
        ["GitHub", "Copilot", "CLI", version, ..] => {
            (crate::known_cli::copilot::CLI, Version::parse(version)?)
        }
        [version] if expected == crate::known_cli::agy::CLI => {
            (crate::known_cli::agy::CLI, Version::parse(version)?)
        }
        _ => return None,
    };
    Some(CliIdentity { cli, version })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AgentEnvironmentConfig;

    /// [`super::recognise`] with what an agent gets under the default `[agent_environment]`.
    fn recognise(command: &str, cli: Option<&str>) -> Recognition {
        super::recognise(command, cli, &AgentEnvironment::default(), &BTreeMap::new())
    }

    /// The environment of a check under the default `[agent_environment]`.
    fn everyday() -> Vec<(OsString, OsString)> {
        check_environment(&AgentEnvironment::default(), std::env::vars_os(), &[])
    }

    /// `pairs` as an inherited environment, with this process's `PATH` so a stand-in runs.
    fn inherited(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::iter::once((OsString::from("PATH"), path))
            .chain(
                pairs
                    .iter()
                    .map(|(name, value)| (OsString::from(name), OsString::from(value))),
            )
            .collect()
    }

    #[test]
    fn a_check_gets_what_the_clis_agents_get_and_nothing_else_dux_inherited() {
        let dir = tempfile::tempdir().expect("tempdir");
        let seen = dir.path().join("seen");
        let path = dir.path().join("claude");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "echo \"$ANTHROPIC_API_KEY|$OPENAI_API_KEY|$AWS_SECRET|$CLAUDECODE|$DISABLE_AUTOUPDATER|$CARGO_PKG_NAME\" >> '{}'\necho '2.1.348 (Claude Code)'\n",
                seen.display()
            ),
        );
        assert!(
            std::env::var_os("CARGO_PKG_NAME").is_some(),
            "cargo names the package to every test process, so the check could inherit it"
        );
        let command = path.to_str().unwrap();
        let allowed =
            AgentEnvironment::for_command(&AgentEnvironmentConfig::default(), command, None);
        let environment = check_environment(
            &allowed,
            inherited(&[
                ("ANTHROPIC_API_KEY", "mine"),
                ("OPENAI_API_KEY", "codexs"),
                ("AWS_SECRET", "held"),
                ("CLAUDECODE", "1"),
            ]),
            &[],
        );
        assert_eq!(
            recognise_at(command, None, &environment, Instant::now(), RETRY_AFTER),
            identity(crate::known_cli::claude::CLI, "2.1.348")
        );
        assert_eq!(
            std::fs::read_to_string(&seen).expect("seen"),
            "mine||||1|\n",
            "Claude's own variable and its update switch, nothing else"
        );
    }

    #[test]
    fn an_answer_is_asked_again_under_other_agent_environment_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "codex", "codex-cli 0.177.4", "0");
        let command = path.to_str().unwrap();
        let held_back = AgentEnvironmentConfig {
            passthrough: Vec::new(),
            ..AgentEnvironmentConfig::default()
        };
        let passed = AgentEnvironmentConfig {
            passthrough: vec!["AWS_*".to_string()],
            ..AgentEnvironmentConfig::default()
        };
        let ask_under = |groups: &AgentEnvironmentConfig| {
            let allowed = AgentEnvironment::for_command(groups, command, None);
            let environment =
                check_environment(&allowed, inherited(&[("AWS_PROFILE", "work")]), &[]);
            recognise_at(command, None, &environment, Instant::now(), RETRY_AFTER)
        };
        assert_eq!(
            ask_under(&held_back),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(
            ask_under(&held_back),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(runs(dir.path()).len(), 1, "the same settings ask once");
        assert_eq!(
            ask_under(&passed),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(runs(dir.path()).len(), 2, "other settings ask again");
    }

    #[test]
    fn a_check_gets_the_global_env_over_what_the_agents_inherit_and_the_update_switch_wins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let seen = dir.path().join("seen");
        let path = dir.path().join("claude");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "echo \"$WRAPPER_TOKEN|$ANTHROPIC_API_KEY|$DISABLE_AUTOUPDATER|$FROM_HOME\" >> '{}'\necho '2.1.348 (Claude Code)'\n",
                seen.display()
            ),
        );
        let command = path.to_str().unwrap();
        let allowed =
            AgentEnvironment::for_command(&AgentEnvironmentConfig::default(), command, None);
        let global_env = [
            ("WRAPPER_TOKEN".to_string(), "from-env".to_string()),
            ("ANTHROPIC_API_KEY".to_string(), "from-env-too".to_string()),
            ("DISABLE_AUTOUPDATER".to_string(), "0".to_string()),
        ];
        let environment = check_environment(
            &allowed,
            inherited(&[("ANTHROPIC_API_KEY", "inherited")]),
            &global_env,
        );
        assert_eq!(
            recognise_at(command, None, &environment, Instant::now(), RETRY_AFTER),
            identity(crate::known_cli::claude::CLI, "2.1.348")
        );
        assert_eq!(
            std::fs::read_to_string(&seen).expect("seen"),
            "from-env|from-env-too|1|\n",
            "[env] reaches the check and replaces an inherited value; the update switch wins"
        );
    }

    #[test]
    fn a_global_env_that_cannot_be_resolved_leaves_the_check_running_without_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "codex", "codex-cli 0.177.4", "0");
        let command = path.to_str().unwrap();
        let broken = BTreeMap::from([
            ("GOOD".to_string(), "fine".to_string()),
            ("BROKEN".to_string(), "${NEVER_CLOSED".to_string()),
        ]);
        assert_eq!(
            super::recognise(command, None, &AgentEnvironment::default(), &broken),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(
            super::recognise_in_look(command, None, &AgentEnvironment::default(), &broken),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(global_env_of(&broken), Vec::new());
    }

    #[test]
    fn an_answer_is_asked_again_when_the_global_env_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "codex", "codex-cli 0.177.4", "0");
        let command = path.to_str().unwrap();
        let allowed = AgentEnvironment::default();
        let ask_under = |value: &str| {
            let global_env = [("WRAPPER_TOKEN".to_string(), value.to_string())];
            let environment = check_environment(&allowed, inherited(&[]), &global_env);
            recognise_at(command, None, &environment, Instant::now(), RETRY_AFTER)
        };
        ask_under("one");
        ask_under("one");
        assert_eq!(runs(dir.path()).len(), 1, "the same [env] asks once");
        ask_under("two");
        assert_eq!(runs(dir.path()).len(), 2, "another [env] asks again");
    }

    /// A script at `dir/name` that appends a line to `dir/runs` each time it is
    /// run, waits `delay`, then prints `answer` to `--version`.
    fn stand_in(dir: &Path, name: &str, answer: &str, delay: &str) -> PathBuf {
        let path = dir.join(name);
        let runs = dir.join("runs");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "echo \"$*\" >> '{}'\nsleep {delay}\necho '{answer}'\n",
                runs.display()
            ),
        );
        path
    }

    fn runs(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("runs"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn identity(cli: KnownCli, version: &str) -> Recognition {
        Recognition::Known(CliIdentity {
            cli,
            version: Version::parse(version).unwrap(),
        })
    }

    #[test]
    fn the_answer_decides_and_not_the_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(
            dir.path(),
            "cursor-agent",
            "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]",
            "0",
        );
        assert_eq!(
            recognise(path.to_str().unwrap(), None),
            identity(crate::known_cli::grok::CLI, "2.0.21")
        );
        assert_eq!(runs(dir.path()), ["--version"]);
    }

    #[test]
    fn a_command_with_another_name_is_never_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "mytool", "2.1.348 (Claude Code)", "0");
        assert_eq!(
            recognise(path.to_str().unwrap(), None),
            Recognition::NotKnown
        );
        assert_eq!(
            recognise(path.to_str().unwrap(), Some("gemini")),
            Recognition::NotKnown,
            "a cli setting dux does not know runs nothing either"
        );
        assert_eq!(runs(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_link_is_named_by_itself_and_not_by_the_file_it_points_to() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = stand_in(dir.path(), "2.1.348", "2.1.348 (Claude Code)", "0");
        let link = dir.path().join("claude");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        assert_eq!(
            recognise(link.to_str().unwrap(), None),
            identity(crate::known_cli::claude::CLI, "2.1.348")
        );
    }

    #[test]
    fn a_wrapper_with_a_cli_setting_is_asked_and_its_version_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "work-claude", "2.1.400 (Claude Code)", "0");
        assert_eq!(
            recognise(path.to_str().unwrap(), Some("claude")),
            identity(crate::known_cli::claude::CLI, "2.1.400")
        );
        assert_eq!(runs(dir.path()), ["--version"]);
    }

    #[test]
    fn each_cli_s_switch_goes_with_its_question() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "copilot", "GitHub Copilot CLI 1.0.127.", "0");
        assert_eq!(
            recognise(path.to_str().unwrap(), None),
            identity(crate::known_cli::copilot::CLI, "1.0.127")
        );
        assert_eq!(runs(dir.path()), ["--no-auto-update --version"]);
    }

    #[test]
    fn the_known_answers_are_read() {
        let read = |text, expected| read_answer(text, expected, NamedBy::FileName);
        let id = |cli, v: &str| {
            Some(CliIdentity {
                cli,
                version: Version::parse(v).unwrap(),
            })
        };
        assert_eq!(
            read("2.1.348 (Claude Code)\n", crate::known_cli::claude::CLI),
            id(crate::known_cli::claude::CLI, "2.1.348")
        );
        assert_eq!(
            read("codex-cli 0.177.4\n", crate::known_cli::codex::CLI),
            id(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(
            read("opencode v2.4.4\n", crate::known_cli::opencode::CLI),
            id(crate::known_cli::opencode::CLI, "2.4.4")
        );
        assert_eq!(
            read("1.5.31\n", crate::known_cli::agy::CLI),
            id(crate::known_cli::agy::CLI, "1.5.31")
        );
        assert_eq!(
            read("1.5.31\n", crate::known_cli::claude::CLI),
            None,
            "a bare number names only agy"
        );
        assert_eq!(
            read("Usage: thing [options]\n", crate::known_cli::codex::CLI),
            None
        );
        assert_eq!(read("", crate::known_cli::agy::CLI), None);
    }

    #[test]
    fn a_check_runs_with_every_update_switch_variable_and_codexs_update_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let seen = dir.path().join("seen");
        let path = dir.path().join("codex");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "echo \"$*|$DISABLE_AUTOUPDATER|$OPENCODE_DISABLE_AUTOUPDATE|$GROK_DISABLE_AUTOUPDATER|$AGY_CLI_DISABLE_AUTO_UPDATE\" >> '{}'\necho 'codex-cli 0.177.4'\n",
                seen.display()
            ),
        );
        assert_eq!(
            recognise(path.to_str().unwrap(), None),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(
            std::fs::read_to_string(&seen).expect("seen"),
            "-c check_for_update_on_startup=false --version|1|true|1|true\n"
        );
    }

    #[test]
    fn a_version_below_the_first_tracked_one_is_not_tracked() {
        let id = |v: &str| CliIdentity {
            cli: crate::known_cli::claude::CLI,
            version: Version::parse(v).unwrap(),
        };
        assert!(!id("2.1.347").is_tracked_version());
        assert!(id("2.1.348").is_tracked_version());
        assert!(id("2.2.0").is_tracked_version());
    }

    #[test]
    fn two_callers_during_one_check_share_its_answer_and_a_change_asks_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "codex", "codex-cli 0.177.4", "0.5");
        let command = path.to_str().unwrap().to_string();
        let callers: Vec<_> = (0..2)
            .map(|_| {
                let command = command.clone();
                std::thread::spawn(move || recognise(&command, None))
            })
            .collect();
        for caller in callers {
            assert_eq!(
                caller.join().unwrap(),
                identity(crate::known_cli::codex::CLI, "0.177.4")
            );
        }
        assert_eq!(
            recognise(&command, None),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(runs(dir.path()).len(), 1, "one check for three questions");

        stand_in(dir.path(), "codex", "codex-cli 0.180.10", "0");
        assert_eq!(
            recognise(&command, None),
            identity(crate::known_cli::codex::CLI, "0.180.10")
        );
    }

    #[test]
    fn a_failed_check_is_asked_again_after_the_retry_wait_and_not_before() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("codex");
        let runs = dir.path().join("runs");
        let ready = dir.path().join("ready");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "echo run >> '{}'\n[ -e '{}' ] || exit 1\necho 'codex-cli 0.177.4'\n",
                runs.display(),
                ready.display()
            ),
        );
        let command = path.to_str().unwrap();
        let start = Instant::now();

        assert_eq!(
            recognise_at(command, None, &everyday(), start, RETRY_AFTER),
            Recognition::Unanswered
        );
        std::fs::write(&ready, "").expect("make it answer");
        assert_eq!(
            recognise_at(
                command,
                None,
                &everyday(),
                start + RETRY_AFTER / 2,
                RETRY_AFTER
            ),
            Recognition::Unanswered,
            "within the wait a failure stands, and nothing is run"
        );
        assert_eq!(runs_of(&runs), 1);

        assert_eq!(
            recognise_at(
                command,
                None,
                &everyday(),
                start + RETRY_AFTER * 2,
                RETRY_AFTER
            ),
            identity(crate::known_cli::codex::CLI, "0.177.4")
        );
        assert_eq!(runs_of(&runs), 2);
        assert_eq!(
            recognise_at(
                command,
                None,
                &everyday(),
                start + RETRY_AFTER * 4,
                RETRY_AFTER
            ),
            identity(crate::known_cli::codex::CLI, "0.177.4"),
            "an answer is kept for good"
        );
        assert_eq!(runs_of(&runs), 2);
    }

    #[test]
    fn a_check_that_keeps_failing_the_same_way_logs_once_and_a_new_answer_logs_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("codex");
        let ready = dir.path().join("ready");
        crate::conversation::test_scripts::write(
            &path,
            &format!(
                "[ -e '{}' ] || exit 1\necho 'codex-cli 0.177.4'\n",
                ready.display()
            ),
        );
        let command = path.to_str().unwrap();
        let start = Instant::now();
        let shown = path.display().to_string();
        let lines_about_it = |lines: Vec<String>| {
            lines
                .into_iter()
                .filter(|line| line.contains(&shown))
                .count()
        };

        let ((), lines) = crate::logger::capture_for_test(|| {
            for round in 1..=3 {
                assert_eq!(
                    recognise_at(
                        command,
                        None,
                        &everyday(),
                        start + RETRY_AFTER * 2 * round,
                        RETRY_AFTER
                    ),
                    Recognition::Unanswered
                );
            }
        });
        assert_eq!(lines_about_it(lines), 1, "three failed checks, one line");

        std::fs::write(&ready, "").expect("make it answer");
        let (_, lines) = crate::logger::capture_for_test(|| {
            recognise_at(
                command,
                None,
                &everyday(),
                start + RETRY_AFTER * 8,
                RETRY_AFTER,
            )
        });
        assert_eq!(lines_about_it(lines), 1, "the new answer is logged");
    }

    #[test]
    fn the_periodic_look_asks_a_failed_check_again_only_after_ten_minutes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("codex");
        let runs = dir.path().join("runs");
        crate::conversation::test_scripts::write(
            &path,
            &format!("echo run >> '{}'\nexit 1\n", runs.display()),
        );
        let command = path.to_str().unwrap();
        let start = Instant::now();

        recognise_at(command, None, &everyday(), start, LOOK_RETRY_AFTER);
        recognise_at(
            command,
            None,
            &everyday(),
            start + RETRY_AFTER * 2,
            LOOK_RETRY_AFTER,
        );
        assert_eq!(
            runs_of(&runs),
            1,
            "the look leaves a failure alone for ten minutes"
        );

        recognise_at(
            command,
            None,
            &everyday(),
            start + RETRY_AFTER * 2,
            RETRY_AFTER,
        );
        assert_eq!(runs_of(&runs), 2, "a launch asks again after a minute");

        recognise_at(
            command,
            None,
            &everyday(),
            start + LOOK_RETRY_AFTER * 2,
            LOOK_RETRY_AFTER,
        );
        assert_eq!(runs_of(&runs), 3, "the look asks again after ten minutes");
    }

    fn runs_of(runs: &Path) -> usize {
        std::fs::read_to_string(runs)
            .unwrap_or_default()
            .lines()
            .count()
    }
}
