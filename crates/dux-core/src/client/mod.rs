//! The command line's client: how `dux <resource> …` reaches a running dux,
//! prints what it answers and says how a command ended.
//!
//! The client never opens `sessions.sqlite3`. Everything the database holds is
//! read and changed through a running dux, over a [`transport::Transport`]: the
//! control socket of the dux on this machine, or the web listeners of a saved
//! remote. A target that does not answer stops the command; nothing falls back
//! to another one.

pub mod config_resources;
pub mod connect;
pub mod output;
pub mod reload;
pub mod remotes;
pub mod server_inspect;
pub mod sign_in;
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
    /// Refused: another device is driving it or lost its connection while
    /// driving it, another change is in the way, or a confirmation was declined
    /// or could not be asked.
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
                "refused: another device is driving it or lost its connection while driving \
                 it, another change is in the way, or the change was not confirmed"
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

/// What a failure to print a command's result to stdout means for how the
/// command ends. A reader that went away (`| head`) is no failure: `None`, and
/// the command ends quietly with its own code. Any other failure is said and
/// ends the command as failed.
pub fn print_failure(error: &std::io::Error) -> Option<CliError> {
    if error.kind() == std::io::ErrorKind::BrokenPipe {
        return None;
    }
    Some(CliError::new(
        Exit::Failed,
        format!("could not print the result: {error}"),
    ))
}
