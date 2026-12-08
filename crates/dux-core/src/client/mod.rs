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
            Exit::Failed => {
                // backtick-ok: printed by `dux --help` and the reference page only.
                "the change failed or partly failed, what was named does not exist, the password \
                 is wrong, this address is banned, or `[server.auth]` is broken on the server"
            }
            Exit::Usage => {
                "the command line is wrong: a bad flag, a name two things share, an unknown remote"
            }
            Exit::Refused => {
                "refused: dux understood the request and did not do it; the sentence it \
                 printed says why and what to do next"
            }
            Exit::NotRunning => {
                "dux isn't running, or does not answer (including a read, sign-in or sign-out \
                 answered 502, 503 or 504 with no dux reason, or a change answered 503 with no \
                 dux reason)"
            }
            Exit::PasswordNeeded => {
                // backtick-ok: printed by `dux --help` and the reference page only.
                "the remote asks for its password and this machine needs a sign-in there (none \
                 saved, or the saved one ended); sign in with `dux remote login`"
            }
            Exit::Unknown => {
                "the outcome is unknown: the wait ran out and the change keeps running, or a \
                 change was sent and its answer was lost, said dux stopped answering before \
                 reporting the outcome, was a 500, 502 or 504 with no dux reason, or was a \
                 success answer that is not the one a change gets"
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

    /// Every exit code's row in `command-line.md` and `cli-reference.md` says
    /// what `Exit::meaning` says, apart from the capital and full stop
    /// `command-line.md` puts on its sentences.
    #[test]
    fn the_docs_exit_code_tables_match_each_codes_meaning() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let guide = std::fs::read_to_string(root.join("../../website/docs/command-line.md"))
            .expect("read command-line.md");
        let reference = std::fs::read_to_string(root.join("../../website/docs/cli-reference.md"))
            .expect("read cli-reference.md");
        for exit in Exit::ALL {
            let prefix = format!("| `{}` |", exit.code());
            let guide_row = guide
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .unwrap_or_else(|| {
                    panic!(
                        "command-line.md exit code table has no row for {}",
                        exit.code()
                    )
                });
            let guide_said = guide_row
                .trim()
                .trim_end_matches('|')
                .trim()
                .trim_end_matches('.');
            assert_eq!(
                guide_said.to_lowercase(),
                exit.meaning().to_lowercase(),
                "command-line.md row for exit {}",
                exit.code()
            );

            let ref_row = reference
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .unwrap_or_else(|| {
                    panic!(
                        "cli-reference.md exit code table has no row for {}",
                        exit.code()
                    )
                });
            let ref_said = ref_row.trim().trim_end_matches('|').trim();
            assert_eq!(
                ref_said,
                exit.meaning(),
                "cli-reference.md row for exit {}",
                exit.code()
            );
        }

        let failed = Exit::Failed.meaning();
        assert!(failed.contains("banned"), "{failed}");
        assert!(failed.contains("[server.auth]"), "{failed}");
        let not_running = Exit::NotRunning.meaning();
        for status in ["502", "503", "504"] {
            assert!(not_running.contains(status), "{not_running}");
        }
        let unknown = Exit::Unknown.meaning();
        for expected in [
            "500",
            "502",
            "504",
            "with no dux reason",
            "stopped answering",
            "success answer",
        ] {
            assert!(unknown.contains(expected), "{unknown}");
        }
    }
}
