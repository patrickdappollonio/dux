//! Asks a running dux to reload `config.toml` and reports its operation record:
//! the local one holding `dux.lock` after `dux config set`, or whichever dux
//! `dux reload` selects.

use std::path::Path;
use std::time::Duration;

use super::connect::{Client, Target, connect};
use super::transport::Method;
use super::wait::RecordState;
use super::{CliError, Exit};
use crate::lockfile::LockFileContents;
use crate::reload_signal::{LockHolder, lock_holder};

const RELOAD_PATH: &str = "/api/v1/config/reload";

/// How asking the local dux to reload ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadAnswer {
    /// No dux holds the lock: the change applies the next time one starts.
    NotRunning,
    /// The new settings are in force; the sentence is the running dux's own,
    /// and includes anything only a restart applies.
    Applied(String),
    /// The new config is in force, but one step of applying it failed.
    PartlyApplied(String),
    /// The running dux could not take the file on, so its settings are
    /// unchanged.
    Refused(String),
    /// Something else was in the way, so the reload did not run; nothing is
    /// wrong with the file, and asking again in a moment can work.
    InTheWay(String),
    /// A dux is running but could not be asked, or did not take the request.
    NotReached(String),
    /// The running dux accepted the reload but cannot say how it ends; the
    /// sentence is its own.
    Accepted(String),
    /// Whether the running dux reloaded is not known: the reload was still
    /// running when the wait ended, or dux stopped answering, answered with a
    /// server error or an answer that could not be read, or was lost after it
    /// accepted the reload.
    Unknown(String),
}

/// Ask the dux holding `lock_path` to reload `config.toml` and wait up to
/// `wait` for how it went.
pub fn ask_to_reload(lock_path: &Path, wait: Duration) -> ReloadAnswer {
    let client = match connect(&Target::Local, lock_path) {
        Ok(client) => client,
        Err(error) => {
            // A lock held by a CLI config edit means no dux is running.
            let config_edit = || {
                std::fs::read_to_string(lock_path)
                    .is_ok_and(|text| LockFileContents::parse(&text).config_edit)
            };
            return match lock_holder(lock_path) {
                LockHolder::Free if error.exit == Exit::NotRunning => ReloadAnswer::NotRunning,
                LockHolder::Held(_) if config_edit() => ReloadAnswer::NotRunning,
                _ => ReloadAnswer::NotReached(error.message),
            };
        }
    };
    let started = match client.try_change(Method::Post, RELOAD_PATH, None, None) {
        Ok(record) => record,
        Err(refused) if refused.accepted => return ReloadAnswer::Accepted(refused.error.message),
        Err(refused) => {
            let message = refused.error.message;
            return match refused.error.exit {
                Exit::Refused => ReloadAnswer::InTheWay(message),
                Exit::Unknown => ReloadAnswer::Unknown(message),
                Exit::NotRunning => ReloadAnswer::NotReached(message),
                Exit::Failed | Exit::Usage | Exit::PasswordNeeded => ReloadAnswer::Refused(message),
            };
        }
    };
    // Once dux has accepted the reload, a wait that ends without its record
    // leaves the reload's outcome unknown, however the wait ended.
    match client.wait(started, wait) {
        Ok(record) => {
            let in_the_way = in_the_way(&record);
            let message = record.message;
            match record.state {
                RecordState::Succeeded => ReloadAnswer::Applied(message),
                RecordState::Partial => ReloadAnswer::PartlyApplied(message),
                RecordState::Failed if in_the_way => ReloadAnswer::InTheWay(message),
                RecordState::Failed => ReloadAnswer::Refused(message),
                RecordState::Running | RecordState::Unknown => ReloadAnswer::Unknown(message),
            }
        }
        Err(error) => ReloadAnswer::Unknown(error.message),
    }
}

/// Whether a reload's record says it did not run because something else was in
/// the way (the config writer busy when a queued reload came to start), rather
/// than because of the file.
fn in_the_way(record: &super::wait::OperationRecord) -> bool {
    record.reason == Some(crate::answer::Reason::InTheWay)
}

/// `dux reload`: ask the dux `client` reaches to reload `config.toml`, wait up to
/// `wait` (`None` prints the operation id at once), and print its own sentence.
///
/// # Errors
///
/// Fails with the dux's sentence when it refused the reload, kept its settings
/// or only partly applied them; [`Exit::Unknown`] when the wait runs out.
pub fn reload(client: &Client, wait: Option<Duration>) -> Result<String, CliError> {
    let started = client.change(Method::Post, RELOAD_PATH, None)?;
    let Some(wait) = wait else {
        return Ok(format!("{}\n", started.id));
    };
    let record = client.wait(started, wait)?;
    match record.state {
        RecordState::Succeeded => Ok(format!("{}\n", record.message)),
        RecordState::Partial => Err(CliError::new(Exit::Failed, record.message)),
        RecordState::Failed if in_the_way(&record) => Err(CliError::new(
            Exit::Refused,
            format!(
                "The running dux kept its current settings because something else was in the \
                 way: {} Nothing is wrong with config.toml; run \"dux reload\" again in a moment.",
                record.message
            ),
        )),
        RecordState::Failed => Err(CliError::new(
            Exit::Failed,
            format!(
                "The running dux kept its current settings. {}. Fix config.toml, then run \
                 \"dux reload\" again.",
                record.message.trim_end_matches('.')
            ),
        )),
        RecordState::Running | RecordState::Unknown => super::wait::outcome(&record),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::test_server::{BUILD, FakeDux, Reply, private_dir};

    fn record(state: &str, message: &str) -> String {
        format!(
            r#"{{"id":"op-9","kind":"config.reload","state":"{state}","message":"{message}","created":[],"removed":[],"parts":[]}}"#
        )
    }

    /// A reload queued behind another that then could not start because the
    /// config writer was busy: failed, for something in the way.
    fn busy_record() -> String {
        r#"{"id":"op-9","kind":"config.reload","state":"failed","message":"Config writer is busy; please retry.","created":[],"removed":[],"parts":[],"reason":"in-the-way"}"#.to_string()
    }

    fn running_dux(dir: &Path, outcome: String) -> (FakeDux, crate::lockfile::SingleInstanceLock) {
        running_dux_answering(dir, (202, record("running", "")), outcome)
    }

    fn running_dux_answering(
        dir: &Path,
        asked: (u16, String),
        outcome: String,
    ) -> (FakeDux, crate::lockfile::SingleInstanceLock) {
        running_dux_replying(dir, move || Reply::json(asked.0, &asked.1), outcome)
    }

    fn running_dux_replying(
        dir: &Path,
        asked: impl Fn() -> Reply + Send + Sync + 'static,
        outcome: String,
    ) -> (FakeDux, crate::lockfile::SingleInstanceLock) {
        let socket = dir.join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            path if path.starts_with("/api/v1/operations/op-9") => Reply::json(200, &outcome),
            "/api/v1/config/reload?operation=1" => asked(),
            _ => Reply::json(404, "{}"),
        });
        let lock_path = dir.join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        (fake, lock)
    }

    #[test]
    fn the_running_duxs_own_outcome_is_what_comes_back() {
        let accepted = || (202, None, record("running", ""));
        let cases = [
            (
                accepted(),
                record("succeeded", "Configuration reloaded."),
                ReloadAnswer::Applied("Configuration reloaded.".to_string()),
            ),
            (
                accepted(),
                record("partial", "One step failed."),
                ReloadAnswer::PartlyApplied("One step failed.".to_string()),
            ),
            (
                accepted(),
                record("failed", "Config reload failed: bad toml"),
                ReloadAnswer::Refused("Config reload failed: bad toml".to_string()),
            ),
            // Queued, then stopped by something in the way: nothing is wrong
            // with the file.
            (
                accepted(),
                busy_record(),
                ReloadAnswer::InTheWay("Config writer is busy; please retry.".to_string()),
            ),
            // Refused as it was asked: the running dux answered, and said no,
            // for the file or because something else was in the way.
            (
                (
                    422,
                    Some("refused"),
                    r#"{"error":"refused","message":"Config writer is busy; please retry."}"#
                        .to_string(),
                ),
                String::new(),
                ReloadAnswer::Refused("Config writer is busy; please retry.".to_string()),
            ),
            (
                (
                    409,
                    Some("in-the-way"),
                    r#"{"error":"in-the-way","message":"another change is in the way"}"#
                        .to_string(),
                ),
                String::new(),
                ReloadAnswer::InTheWay("another change is in the way".to_string()),
            ),
        ];
        for ((status, reason, body), outcome, expected) in cases {
            let dir = private_dir();
            let (fake, _lock) = running_dux_replying(
                dir.path(),
                move || match reason {
                    Some(reason) => Reply::with_headers(
                        status,
                        &[(crate::answer::REASON_HEADER, reason.to_string())],
                        &body,
                    ),
                    None => Reply::json(status, &body),
                },
                outcome,
            );
            let answer = ask_to_reload(&dir.path().join("dux.lock"), Duration::from_secs(10));
            assert_eq!(answer, expected);
            assert!(
                fake.seen()
                    .iter()
                    .any(|s| s.method == "POST" && s.path == "/api/v1/config/reload?operation=1"),
                "{:?}",
                fake.seen()
            );
        }
    }

    #[test]
    fn a_reload_still_running_when_the_wait_ends_is_unknown() {
        let dir = private_dir();
        let (_fake, _lock) = running_dux(dir.path(), record("running", ""));
        let answer = ask_to_reload(&dir.path().join("dux.lock"), Duration::from_secs(1));
        let ReloadAnswer::Unknown(message) = answer else {
            panic!("expected an unknown outcome, got {answer:?}");
        };
        assert!(message.contains("op-9"), "{message}");
    }

    /// dux's sentence here differs from the command line's fallback, so the
    /// fallback cannot pass for it.
    #[test]
    fn a_reload_accepted_without_its_record_is_accepted_in_duxs_own_sentence() {
        use crate::client::stated::{
            ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD, ACCEPTED_WITHOUT_RECORD_SENTENCE,
        };
        const SAID: &str = "This dux accepted the reload and lost its record.";
        assert_ne!(SAID, ACCEPTED_WITHOUT_RECORD_SENTENCE);
        let dir = private_dir();
        let body = serde_json::json!({ "message": SAID }).to_string();
        let (_fake, _lock) = running_dux_replying(
            dir.path(),
            move || {
                Reply::with_headers(
                    202,
                    &[(ACCEPTED_HEADER, ACCEPTED_WITHOUT_RECORD.to_string())],
                    &body,
                )
            },
            String::new(),
        );
        assert_eq!(
            ask_to_reload(&dir.path().join("dux.lock"), Duration::from_secs(1)),
            ReloadAnswer::Accepted(SAID.to_string())
        );
    }

    #[test]
    fn no_dux_running_is_said_apart_from_one_that_cannot_be_asked() {
        let dir = private_dir();
        let lock_path = dir.path().join("dux.lock");
        assert_eq!(
            ask_to_reload(&lock_path, Duration::from_secs(1)),
            ReloadAnswer::NotRunning
        );

        let _lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        let ReloadAnswer::NotReached(message) = ask_to_reload(&lock_path, Duration::from_secs(1))
        else {
            panic!("a held lock that names no socket yet cannot be asked");
        };
        assert!(
            message.contains("is still starting and has not opened its control socket yet"),
            "{message}"
        );
    }

    #[test]
    fn a_lock_held_by_a_config_edit_is_no_dux_running() {
        let dir = private_dir();
        let lock_path = dir.path().join("dux.lock");
        let mut lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        lock.mark_config_edit();
        assert_eq!(
            ask_to_reload(&lock_path, Duration::from_secs(1)),
            ReloadAnswer::NotRunning
        );
    }

    /// `dux reload` against the dux `asked` and `outcome` describe, waiting
    /// `wait`.
    fn reload_with(
        asked: (u16, Option<&'static str>, String),
        outcome: String,
        wait: Option<Duration>,
    ) -> Result<String, CliError> {
        let dir = private_dir();
        let (status, reason, body) = asked;
        let (_fake, _lock) = running_dux_replying(
            dir.path(),
            move || match reason {
                Some(reason) => Reply::with_headers(
                    status,
                    &[(crate::answer::REASON_HEADER, reason.to_string())],
                    &body,
                ),
                None => Reply::json(status, &body),
            },
            outcome,
        );
        let client = connect(&Target::Local, &dir.path().join("dux.lock")).unwrap();
        reload(&client, wait)
    }

    #[test]
    fn dux_reload_prints_the_running_duxs_own_outcome_and_exits_by_it() {
        let accepted = || (202, None, record("running", ""));
        let wait = Some(Duration::from_secs(10));
        assert_eq!(
            reload_with(
                accepted(),
                record("succeeded", "Configuration reloaded."),
                wait
            )
            .unwrap(),
            "Configuration reloaded.\n"
        );
        let partial =
            reload_with(accepted(), record("partial", "One step failed."), wait).unwrap_err();
        assert_eq!(
            (partial.exit, partial.message.as_str()),
            (Exit::Failed, "One step failed.")
        );
        let failed = reload_with(
            accepted(),
            record("failed", "Config reload failed: bad toml"),
            wait,
        )
        .unwrap_err();
        assert_eq!(
            (failed.exit, failed.message.as_str()),
            (
                Exit::Failed,
                "The running dux kept its current settings. Config reload failed: bad toml. Fix \
                 config.toml, then run \"dux reload\" again."
            )
        );
        let refused = reload_with(
            (
                409,
                Some("in-the-way"),
                r#"{"message":"another change is in the way"}"#.to_string(),
            ),
            String::new(),
            wait,
        )
        .unwrap_err();
        assert_eq!(refused.exit, Exit::Refused);
        let in_the_way = reload_with(accepted(), busy_record(), wait).unwrap_err();
        assert_eq!(
            (in_the_way.exit, in_the_way.message.as_str()),
            (
                Exit::Refused,
                "The running dux kept its current settings because something else was in the \
                 way: Config writer is busy; please retry. Nothing is wrong with config.toml; run \
                 \"dux reload\" again in a moment."
            )
        );
    }

    #[test]
    fn dux_reload_not_waited_for_prints_its_id_and_one_the_wait_ran_out_on_is_unknown() {
        let accepted = || (202, None, record("running", ""));
        assert_eq!(
            reload_with(accepted(), record("running", ""), None).unwrap(),
            "op-9\n"
        );
        let unknown = reload_with(
            accepted(),
            record("running", ""),
            Some(Duration::from_secs(1)),
        )
        .unwrap_err();
        assert_eq!(unknown.exit, Exit::Unknown);
        assert!(unknown.message.contains("op-9"), "{}", unknown.message);
    }
}
