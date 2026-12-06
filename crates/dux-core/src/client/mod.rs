//! Command-line client for reaching a running dux over [`transport::Transport`].
//! Never opens `sessions.sqlite3` or falls back to another target.

pub mod config_resources;
pub mod connect;
pub mod output;
pub mod providers;
pub mod reload;
pub mod remotes;
pub mod server_inspect;
pub mod sign_in;
pub mod stated;
pub mod transport;
pub mod wait;
pub mod workspace;

#[cfg(test)]
mod test_server;

/// How a command ended, as its process exit code. Scripts read these, so a
/// number never changes meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The change failed, or what was asked for does not exist.
    Failed,
    /// The command line itself is wrong.
    Usage,
    /// Refused: another device is driving or recently dropped, another change is
    /// in the way, confirmation was declined or unavailable, there were too many
    /// sign-in attempts, or the server is at capacity.
    Refused,
    /// No dux is running, or it does not answer.
    NotRunning,
    /// The remote asks for its password and this client has no sign-in.
    PasswordNeeded,
    /// The change was sent but its outcome is not known yet.
    Unknown,
}

impl Exit {
    /// Every way a command can fail, in the order of their codes.
    pub const ALL: [Exit; 6] = [
        Exit::Failed,
        Exit::Usage,
        Exit::Refused,
        Exit::NotRunning,
        Exit::PasswordNeeded,
        Exit::Unknown,
    ];

    /// What the code tells the person or script that reads it, as the help
    /// and the reference page print it.
    pub fn meaning(self) -> &'static str {
        match self {
            Exit::Failed => "the change failed, or what was named does not exist",
            Exit::Usage => "the command line is wrong",
            Exit::Refused => {
                "refused: somebody is connected, another device is driving it or lost its \
                 connection while driving it, what the change was based on has changed, the \
                 new agent's branch already exists, or the change was not confirmed; waiting \
                 and trying again helps only when another change is in the way, another agent \
                 is being created, there were too many sign-in attempts, or the server is at \
                 capacity"
            }
            Exit::NotRunning => "dux isn't running, or does not answer",
            Exit::PasswordNeeded => {
                // backtick-ok: printed by `dux --help` and the reference page only.
                "the remote asks for its password; sign in with `dux remote login`"
            }
            Exit::Unknown => {
                "the outcome is unknown: the wait ran out, and the change keeps running"
            }
        }
    }

    /// The process exit code.
    pub fn code(self) -> i32 {
        match self {
            Exit::Failed => 1,
            Exit::Usage => 2,
            Exit::Refused => 3,
            Exit::NotRunning => 4,
            Exit::PasswordNeeded => 5,
            Exit::Unknown => 6,
        }
    }
}

/// A command that did not succeed: the sentence for stderr and the exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliError {
    /// The exit code.
    pub exit: Exit,
    /// The sentence for stderr.
    pub message: String,
}

impl CliError {
    /// An error with this exit code and sentence.
    pub fn new(exit: Exit, message: impl Into<String>) -> Self {
        Self {
            exit,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// The version of the API this client speaks, compared with what
/// `GET /api/v1/build` reports.
pub const API_VERSION: u64 = 1;

/// Maps a stdout write error to a CLI exit: `BrokenPipe` returns `None` (quiet
/// exit for downstream readers like `| head`), and any other error fails.
pub fn print_failure(error: &std::io::Error) -> Option<CliError> {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        return None;
    }
    Some(CliError::new(
        Exit::Failed,
        format!("could not print the result: {error}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::Exit;

    /// Every reason that exits 3 is in the code's text and the page's row, and
    /// "wait and try again" is said only of the reasons where waiting helps.
    #[test]
    fn exit_three_names_every_reason_and_waits_only_where_waiting_helps() {
        let code_text = Exit::Refused.meaning();
        let page = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../website/docs/command-line.md"),
        )
        .unwrap();
        let row = page
            .lines()
            .find(|line| line.starts_with("| `3` |"))
            .expect("the exit code table has a row for 3");
        let marker = "waiting and trying again helps";
        let no_wait = [
            "somebody is connected",
            "another device is driving it",
            "has changed",
            "already exists",
            "was not confirmed",
        ];
        let wait = [
            "another change is in the way",
            "another agent is being created",
            "too many sign-in attempts",
            "server is at capacity",
        ];
        for (what, text) in [("code", code_text), ("page", row)] {
            let at = text
                .find(marker)
                .unwrap_or_else(|| panic!("{what}: no {marker:?}: {text}"));
            for phrase in no_wait {
                let found = text.find(phrase);
                assert!(found.is_some_and(|i| i < at), "{what}: {phrase:?}: {text}");
            }
            for phrase in wait {
                let found = text.find(phrase);
                assert!(found.is_some_and(|i| i > at), "{what}: {phrase:?}: {text}");
            }
            assert!(!text.contains("wait and try again"), "{what}: {text}");
        }
    }
}
