//! Which known CLI a provider's command runs, and its version.
//!
//! The file name of `command`, as written and without following links, says
//! whether to ask at all: a command named after a known CLI, or after one of the
//! names Grok installs itself under, is run once with `--version`, and its answer
//! decides. A command with any other name is never run, because a program that
//! ignores `--version` would start working. A `cli` setting names the CLI behind
//! a wrapper with another name; the wrapper is then asked the same way.
//!
//! Answers are kept for the life of the process, by the resolved path and the
//! file's size and modification time, so an update is asked about again. Two
//! callers asking about one file while the check runs share its answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use super::{CliIdentity, KnownCli, UPDATE_SWITCH_VARIABLES, Version};
use crate::bounded_command::{ChildGroup, CommandOutcome, run_command_with_timeout};

/// How long a CLI may take to answer `--version`.
const CHECK_LIMIT: Duration = Duration::from_secs(10);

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
        "cursor-agent" | "agent-host" => Some(KnownCli::Grok),
        other => KnownCli::parse(other),
    }
}

/// The CLI a provider's command would be asked about as, from its `cli` setting
/// or its file name, without running it; `None` when it is never asked.
pub(crate) fn expected_cli(command: &str, cli: Option<&str>) -> Option<KnownCli> {
    match cli.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => KnownCli::parse(value),
        None => cli_named(command.trim()),
    }
}

/// Which CLI `command` runs. `cli` is the provider's `cli` setting: a value that
/// names no known CLI means the command is not known and is never run. Blocks
/// for up to the check's limit the first time a file is asked about, so call it
/// from a worker.
pub fn recognise(command: &str, cli: Option<&str>) -> Recognition {
    let forced = match cli.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => match KnownCli::parse(value) {
            Some(cli) => Some(cli),
            None => return Recognition::NotKnown,
        },
        None => None,
    };
    let Some(expected) = forced.or_else(|| cli_named(command.trim())) else {
        return Recognition::NotKnown;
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
        named_by: if forced.is_some() {
            NamedBy::Setting
        } else {
            NamedBy::FileName
        },
    };
    match answer_for(&key) {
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
    Done(Option<CliIdentity>),
}

/// Every check of this process, with the signal that one has ended.
static CHECKS: LazyLock<(Mutex<HashMap<CheckKey, Slot>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

/// The answer for `key`: a kept one, the one a running check gives, or a new
/// check's.
fn answer_for(key: &CheckKey) -> Option<CliIdentity> {
    let (checks, ended) = &*CHECKS;
    let mut map = checks.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        match map.get(key) {
            Some(Slot::Done(answer)) => return answer.clone(),
            Some(Slot::Running) => {
                map = ended.wait(map).unwrap_or_else(PoisonError::into_inner);
            }
            None => {
                map.insert(key.clone(), Slot::Running);
                break;
            }
        }
    }
    drop(map);
    let mut running = RunningCheck { key, answer: None };
    running.answer = ask(key);
    running.answer.clone()
}

/// Records a check's answer when it ends, and "no answer" when it panics, so
/// nobody waits on it forever.
struct RunningCheck<'a> {
    key: &'a CheckKey,
    answer: Option<CliIdentity>,
}

impl Drop for RunningCheck<'_> {
    fn drop(&mut self) {
        let (checks, ended) = &*CHECKS;
        let answer = self.answer.take();
        checks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.key.clone(), Slot::Done(answer));
        ended.notify_all();
    }
}

/// Run the file with `--version` and read its answer.
fn ask(key: &CheckKey) -> Option<CliIdentity> {
    // Test builds run only stand-ins a test wrote, never a developer's real CLI.
    #[cfg(any(test, feature = "test-support"))]
    if !key.path.starts_with(std::env::temp_dir()) {
        crate::logger::warn(&format!(
            "test guard: did not ask {} for its version, which is outside the temporary folder",
            key.path.display()
        ));
        return None;
    }
    let mut command = Command::new(&key.path);
    command.args(key.expected.update_switch_args());
    command.arg("--version");
    for (name, value) in UPDATE_SWITCH_VARIABLES {
        command.env(name, value);
    }
    let outcome = run_command_with_timeout(
        command,
        ChildGroup::New,
        CHECK_LIMIT,
        crate::bounded_command::DEFAULT_READER_DRAIN,
        &key.path.display().to_string(),
    );
    let shown = key.path.display();
    let answer = match outcome {
        CommandOutcome::Completed(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            let answer = read_answer(&text, key.expected, key.named_by);
            if answer.is_none() {
                let first = text.lines().map(str::trim).find(|line| !line.is_empty());
                crate::logger::info(&format!(
                    "{shown} answered --version with {:?}, which names no CLI dux knows; \
                     it runs as configured",
                    first.unwrap_or("")
                ));
            }
            answer
        }
        CommandOutcome::Completed(output) => {
            crate::logger::info(&format!(
                "{shown} --version exited with {}; it runs as configured",
                output.status
            ));
            None
        }
        CommandOutcome::TimedOut => {
            crate::logger::warn(&format!(
                "{shown} did not answer --version within {} seconds; it runs as configured",
                CHECK_LIMIT.as_secs()
            ));
            None
        }
        CommandOutcome::Failed(reason) | CommandOutcome::NotFound(reason) => {
            crate::logger::info(&format!(
                "could not ask {shown} for its version: {reason}; it runs as configured"
            ));
            None
        }
    };
    if let Some(identity) = &answer {
        crate::logger::info(&format!(
            "{shown} is {} {}",
            identity.cli.display_name(),
            identity.version
        ));
    }
    answer
}

/// The CLI and version in a `--version` answer. Each CLI's answer names it,
/// except agy's, which is a bare number: for a command named `agy` that number
/// is agy's. With a `cli` setting, the answer only gives the version.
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
            (KnownCli::Claude, Version::parse(version)?)
        }
        ["codex-cli", version, ..] => (KnownCli::Codex, Version::parse(version)?),
        ["opencode", version, ..] => (KnownCli::OpenCode, Version::parse(version)?),
        ["grok", version, ..] => (KnownCli::Grok, Version::parse(version)?),
        ["GitHub", "Copilot", "CLI", version, ..] => (KnownCli::Copilot, Version::parse(version)?),
        [version] if expected == KnownCli::Agy => (KnownCli::Agy, Version::parse(version)?),
        _ => return None,
    };
    Some(CliIdentity { cli, version })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A script at `dir/name` that appends a line to `dir/runs` each time it is
    /// run, waits `delay`, then prints `answer` to `--version`.
    fn stand_in(dir: &Path, name: &str, answer: &str, delay: &str) -> PathBuf {
        let path = dir.join(name);
        let runs = dir.join("runs");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\nsleep {delay}\necho '{answer}'\n",
                runs.display()
            ),
        )
        .expect("write the stand-in");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make it executable");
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
            identity(KnownCli::Grok, "2.0.21")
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
            identity(KnownCli::Claude, "2.1.348")
        );
    }

    #[test]
    fn a_wrapper_with_a_cli_setting_is_asked_and_its_version_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "work-claude", "2.1.400 (Claude Code)", "0");
        assert_eq!(
            recognise(path.to_str().unwrap(), Some("claude")),
            identity(KnownCli::Claude, "2.1.400")
        );
        assert_eq!(runs(dir.path()), ["--version"]);
    }

    #[test]
    fn each_cli_s_switch_goes_with_its_question() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = stand_in(dir.path(), "copilot", "GitHub Copilot CLI 1.0.127.", "0");
        assert_eq!(
            recognise(path.to_str().unwrap(), None),
            identity(KnownCli::Copilot, "1.0.127")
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
            read("2.1.348 (Claude Code)\n", KnownCli::Claude),
            id(KnownCli::Claude, "2.1.348")
        );
        assert_eq!(
            read("codex-cli 0.177.4\n", KnownCli::Codex),
            id(KnownCli::Codex, "0.177.4")
        );
        assert_eq!(
            read("opencode v2.4.4\n", KnownCli::OpenCode),
            id(KnownCli::OpenCode, "2.4.4")
        );
        assert_eq!(read("1.5.31\n", KnownCli::Agy), id(KnownCli::Agy, "1.5.31"));
        assert_eq!(
            read("1.5.31\n", KnownCli::Claude),
            None,
            "a bare number names only agy"
        );
        assert_eq!(read("Usage: thing [options]\n", KnownCli::Codex), None);
        assert_eq!(read("", KnownCli::Agy), None);
    }

    #[test]
    fn a_version_below_the_first_tracked_one_is_not_tracked() {
        let id = |v: &str| CliIdentity {
            cli: KnownCli::Claude,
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
            assert_eq!(caller.join().unwrap(), identity(KnownCli::Codex, "0.177.4"));
        }
        assert_eq!(
            recognise(&command, None),
            identity(KnownCli::Codex, "0.177.4")
        );
        assert_eq!(runs(dir.path()).len(), 1, "one check for three questions");

        stand_in(dir.path(), "codex", "codex-cli 0.180.10", "0");
        assert_eq!(
            recognise(&command, None),
            identity(KnownCli::Codex, "0.180.10")
        );
    }
}
