//! The agent CLIs whose command lines dux builds itself, and what a launch of
//! any CLI must not inherit from the dux that starts it.
//!
//! A provider is any command. Six of them dux knows by their own answer to
//! `--version` (see [`recognise`]); every other command runs as configured.

pub mod recognise;

use std::fmt;

/// A CLI dux knows and builds command lines for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KnownCli {
    /// Claude Code.
    Claude,
    /// `OpenAI` Codex.
    Codex,
    /// `OpenCode`.
    OpenCode,
    /// GitHub Copilot CLI.
    Copilot,
    /// Grok Build.
    Grok,
    /// Google Antigravity CLI, `agy`.
    Agy,
}

impl KnownCli {
    /// Every known CLI, in the order the docs list them.
    pub const ALL: [Self; 6] = [
        Self::Claude,
        Self::Codex,
        Self::OpenCode,
        Self::Copilot,
        Self::Grok,
        Self::Agy,
    ];

    /// The name a `cli` setting uses for this CLI, which is also its command's
    /// usual file name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Copilot => "copilot",
            Self::Grok => "grok",
            Self::Agy => "agy",
        }
    }

    /// The CLI a `cli` setting names, matched exactly.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cli| cli.as_str() == name)
    }

    /// The CLI's own name, for a sentence.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
            Self::Copilot => "Copilot",
            Self::Grok => "Grok",
            Self::Agy => "Antigravity",
        }
    }

    /// The oldest version whose conversations dux tracks: the version each CLI's
    /// behaviour was tried on. An older one runs as an untracked command.
    pub fn first_tracked_version(self) -> Version {
        let parts: &[u32] = match self {
            Self::Claude => &[2, 1, 348],
            Self::Codex => &[0, 177, 4],
            Self::OpenCode => &[2, 4, 4],
            Self::Copilot => &[1, 0, 127],
            Self::Grok => &[2, 0, 21],
            Self::Agy => &[1, 5, 31],
        };
        Version(parts.to_vec())
    }

    /// The command-line options that keep this CLI from updating itself.
    /// The CLIs whose switch is a variable return none; see [`UPDATE_SWITCH_VARIABLES`].
    pub(crate) const fn update_switch_args(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["-c", "check_for_update_on_startup=false"],
            Self::Copilot => &["--no-auto-update"],
            Self::Claude | Self::OpenCode | Self::Grok | Self::Agy => &[],
        }
    }
}

impl fmt::Display for KnownCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The variables that keep Claude, `OpenCode`, Grok and agy from updating
/// themselves. Each is read by one CLI only, so a check sets them all.
pub(crate) const UPDATE_SWITCH_VARIABLES: &[(&str, &str)] = &[
    ("DISABLE_AUTOUPDATER", "1"),
    ("OPENCODE_DISABLE_AUTOUPDATE", "true"),
    ("GROK_DISABLE_AUTOUPDATER", "1"),
    ("AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
];

/// A version number as a CLI prints it: dot-separated numbers, compared part
/// by part, a missing part counting as 0.
#[derive(Clone, Debug)]
pub struct Version(Vec<u32>);

impl Version {
    /// Read a version from one word of a CLI's answer, such as `2.1.348`,
    /// `v2.4.4` or `1.0.127.`. A suffix after `-` or `+` is ignored. `None` for
    /// a word with fewer than two numeric parts.
    pub fn parse(word: &str) -> Option<Self> {
        let word = word.strip_prefix('v').unwrap_or(word);
        let word = word.strip_suffix('.').unwrap_or(word);
        let core = word.split(['-', '+']).next().unwrap_or(word);
        let parts = core
            .split('.')
            .map(|part| {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                part.parse::<u32>().ok()
            })
            .collect::<Option<Vec<u32>>>()?;
        (parts.len() >= 2).then_some(Self(parts))
    }

    fn part(&self, index: usize) -> u32 {
        self.0.get(index).copied().unwrap_or(0)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let len = self.0.len().max(other.0.len());
        (0..len)
            .map(|i| self.part(i).cmp(&other.part(i)))
            .find(|ordering| ordering.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Version {}

impl std::hash::Hash for Version {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let significant = self
            .0
            .iter()
            .rposition(|part| *part != 0)
            .map_or(0, |i| i + 1);
        self.0[..significant].hash(state);
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for part in &self.0 {
            if !first {
                f.write_str(".")?;
            }
            write!(f, "{part}")?;
            first = false;
        }
        Ok(())
    }
}

/// Which known CLI a provider's command is, and its version.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CliIdentity {
    /// The CLI.
    pub cli: KnownCli,
    /// The version it reported.
    pub version: Version,
}

impl CliIdentity {
    /// Whether this version is new enough for dux to track its conversations.
    pub fn is_tracked_version(&self) -> bool {
        self.version >= self.cli.first_tracked_version()
    }
}

/// Variables a CLI sets for the programs it starts, which mark them as running
/// inside one of its conversations. A CLI dux starts inside an agent's tab would
/// otherwise take the outer conversation for its own.
const INHERITED_MARKS: &[&str] = &[
    "OSC7577_TOKEN",
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CODEX_THREAD_ID",
    "GROK_SESSION_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
    "COPILOT_AGENT_SESSION_ID",
    "OMPCODE",
];

/// The beginning of the variables an outer dux gives a launch to report its
/// conversation with.
const INHERITED_MARK_PREFIX: &str = "DUX_REPORT_";

/// The variables a launch must not inherit: every listed mark, and each name in
/// `inherited` that begins like an outer dux's report variables. Removed before
/// the person's own `[env]` is applied, so a mark set there still reaches the CLI.
pub(crate) fn marks_to_remove<'a>(inherited: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    INHERITED_MARKS
        .iter()
        .copied()
        .chain(
            inherited
                .into_iter()
                .filter(|name| name.starts_with(INHERITED_MARK_PREFIX)),
        )
        .map(str::to_string)
        .collect()
}

/// Stand-in programs for tests that write a script and run it at once.
#[cfg(any(test, feature = "test-support"))]
pub mod test_scripts {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// The first argument a stand-in answers with a quiet exit, before its body.
    const WARMUP_ARG: &str = "--dux-test-warmup";

    /// Write `body` as the shell script at `path`, executable and ready to run.
    ///
    /// A process another test thread forks while the file is open for writing
    /// keeps that handle until it execs, and exec of the file fails with "text
    /// file busy" until then. The script is run once, answering the warm-up
    /// argument without reaching `body`, so it is free when this returns.
    ///
    /// # Panics
    ///
    /// Panics when the script cannot be written or made executable, or stays busy for ten seconds.
    pub fn write(path: &Path, body: &str) {
        let script = format!("#!/bin/sh\ncase \"$1\" in {WARMUP_ARG}) exit 0 ;; esac\n{body}");
        let mut file = std::fs::File::create(path).expect("create the stand-in");
        file.write_all(script.as_bytes())
            .expect("write the stand-in");
        drop(file);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
        wait_until_runnable(path);
    }

    /// Run `path` with the warm-up argument until it is not busy.
    fn wait_until_runnable(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match std::process::Command::new(path).arg(WARMUP_ARG).status() {
                Ok(_) => return,
                Err(error) if error.raw_os_error() == Some(26) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("the stand-in {} is not runnable: {error}", path.display()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn a_script_still_open_for_writing_is_waited_for() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("stand-in");
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            let open = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .expect("open for writing");
            let busy = std::process::Command::new(&path).status();
            assert_eq!(
                busy.expect_err("busy while open").raw_os_error(),
                Some(26),
                "the precondition: a file open for writing cannot be run"
            );
            let closer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(open);
            });
            wait_until_runnable(&path);
            closer.join().expect("closer");
        }

        #[test]
        fn a_written_script_runs_and_answers_the_warm_up_without_its_body() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("stand-in");
            write(&path, "echo body\n");
            let output = std::process::Command::new(&path).output().expect("run");
            assert_eq!(String::from_utf8_lossy(&output.stdout), "body\n");
            let warm = std::process::Command::new(&path)
                .arg(WARMUP_ARG)
                .output()
                .expect("run");
            assert_eq!(warm.stdout, b"");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_and_not_by_text() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert!(v("2.1.348") > v("2.1.99"));
        assert!(v("0.177.4") < v("0.178"));
        assert_eq!(v("1.5"), v("1.5.0"));
        assert_eq!(v("v2.4.4").to_string(), "2.4.4");
        assert_eq!(v("1.0.127.").to_string(), "1.0.127");
        assert_eq!(v("1.2.3-beta.1").to_string(), "1.2.3");
        assert_eq!(Version::parse("12"), None);
        assert_eq!(Version::parse("(Claude"), None);
    }

    #[test]
    fn only_the_listed_marks_and_the_report_prefix_are_removed() {
        let removed =
            marks_to_remove(["DUX_REPORT_TOKEN", "DUX_HOME", "CLAUDE_CONFIG_DIR", "PATH"]);
        assert!(removed.iter().any(|name| name == "DUX_REPORT_TOKEN"));
        assert!(removed.iter().any(|name| name == "OSC7577_TOKEN"));
        for kept in ["DUX_HOME", "CLAUDE_CONFIG_DIR", "PATH"] {
            assert!(!removed.iter().any(|name| name == kept), "{kept} is kept");
        }
    }
}
