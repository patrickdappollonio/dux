//! Signing the command line in to a remote dux and out again. A sign-in is a
//! CLI token the remote issues for its password; it is kept in
//! `remotes.toml` and sent as a bearer token with every request.

use super::connect::{
    reasonless_not_found, reasonless_sentence, reasonless_unavailable, refusal_for_reason,
    reply_sentence,
};
use super::remotes::Remote;
use super::transport::{HttpTransport, Method, Request, Response, Transport, TransportError};
use super::{CliError, Exit};
use crate::answer::Reason;

/// The label a remote records for this sign-in.
const LABEL: &str = "dux CLI";

fn send(name: &str, remote: &Remote, request: &Request) -> Result<Response, CliError> {
    HttpTransport::new(&remote.url, remote.plain_http())
        .send(request)
        .map_err(|error| match error {
            TransportError::Refused(why) => CliError::new(Exit::Failed, why),
            TransportError::DroppedAfterSend(why) if request.method != Method::Get => {
                CliError::new(
                    Exit::Unknown,
                    format!(
                        "{name} ({}) stopped answering after the request was sent, so whether it \
                         took effect is unknown: {why}. Check the remote before trying again.",
                        remote.url
                    ),
                )
            }
            TransportError::Unreachable(_)
            | TransportError::Dropped(_)
            | TransportError::DroppedAfterSend(_)
            | TransportError::NotOwner(_) => CliError::new(
                Exit::NotRunning,
                format!("{name} ({}) does not answer: {error}", remote.url),
            ),
        })
}

/// What a remote says about itself before a sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDux {
    /// Whether it has a password at all.
    pub password_set: bool,
    /// Its instance id, which a sign-in pins the remote to.
    pub instance: Option<String>,
}

/// Whether the remote has a password at all, and which dux it is.
///
/// # Errors
///
/// Fails when the remote cannot be reached or its answer cannot be read.
pub fn look(name: &str, remote: &Remote) -> Result<RemoteDux, CliError> {
    let reply = send(name, remote, &Request::get("/api/v1/auth/status"))?;
    let status = super::connect::read_auth_status(&format!("{name} ({})", remote.url), &reply)?;
    Ok(RemoteDux {
        password_set: status.password_set,
        instance: status.instance,
    })
}

/// The instance id to keep with a sign-in that just succeeded, read by asking
/// the remote again.
///
/// # Errors
///
/// Fails when the remote cannot be reached, or a different dux answers than the one the sign-in
/// began with.
pub fn pin_after_login(
    name: &str,
    remote: &Remote,
    before: &RemoteDux,
) -> Result<Option<String>, CliError> {
    let after = look(name, remote)?;
    if let (Some(was), Some(now)) = (&before.instance, &after.instance)
        && was != now
    {
        return Err(CliError::new(
            Exit::Failed,
            crate::prose::Prose::new()
                .text(format!(
                    "{name} ({}) became a different dux during the sign-in, so the sign-in was \
                     not kept; run ",
                    remote.url
                ))
                .quoted(format!("dux remote login {name}"))
                .text(" again")
                .plain(),
        ));
    }
    Ok(after.instance)
}

/// A sign-in the remote issued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    /// The remote's CLI token.
    pub token: String,
    /// Why the sign-in this one replaces could not be ended, when it could not.
    pub old_sign_in_kept: Option<String>,
}

/// Sign in with `password` and return the remote's CLI token.
///
/// # Errors
///
/// Fails when the remote cannot be reached, refuses the password, or answers with something that is
/// not a token.
pub fn login(name: &str, remote: &Remote, password: &str) -> Result<SignedIn, CliError> {
    #[derive(serde::Deserialize)]
    struct Issued {
        token: String,
    }

    let body = serde_json::json!({ "password": password, "label": LABEL });
    let reply = send(
        name,
        remote,
        &Request {
            method: Method::Post,
            path: "/api/v1/auth/cli-login".to_string(),
            body: Some(body.to_string().into_bytes()),
            bearer: None,
            timeout: None,
        },
    )?;
    let target = format!("{name} ({})", remote.url);
    if reply.status != 200 {
        return Err(sign_in_refused(name, &target, &reply));
    }
    let token = serde_json::from_slice::<Issued>(&reply.body)
        .map(|issued| issued.token)
        .map_err(|error| {
            CliError::new(
                Exit::Failed,
                format!(
                    "{name} answered the sign-in with something this client cannot read: {error}"
                ),
            )
        })?;
    // Ends the sign-in this one replaces so no token outlives its holder; a 401
    // means it already ended (a password change ends them all).
    let old_sign_in_kept = remote.token.as_deref().and_then(|old| {
        let ended = token_may_go(name, remote).and_then(|()| end_sign_in(name, remote, old));
        let (why, outcome) = match ended {
            Ok(reply) if (200..300).contains(&reply.status) || is_auth_required(&reply) => {
                return None;
            }
            Ok(reply) => (
                sign_in_refused(name, &target, &reply).message,
                EndOutcome::Failed,
            ),
            Err(error) => (
                error.message,
                if error.exit == Exit::Unknown {
                    EndOutcome::Unknown
                } else {
                    EndOutcome::Failed
                },
            ),
        };
        Some(unconfirmed_end_sentence(
            "Signed in again",
            outcome,
            name,
            remote,
            "the previous sign-in",
            &why,
        ))
    });
    Ok(SignedIn {
        token,
        old_sign_in_kept,
    })
}

/// Whether asking the remote to end a sign-in definitely failed or stopped
/// answering after the request was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndOutcome {
    /// The remote was not reached or refused the request.
    Failed,
    /// The request was sent and the remote stopped answering before confirming.
    Unknown,
}

/// Sentence for a sign-in or sign-out whose remote end could not be confirmed:
/// names the remote once and names the sign-in directly in the closing clause.
pub fn unconfirmed_end_sentence(
    opening_done: &str,
    outcome: EndOutcome,
    name: &str,
    remote: &Remote,
    sign_in_noun: &str,
    why: &str,
) -> String {
    let target = format!("{name} ({})", remote.url);
    let trimmed = why.trim_end().trim_end_matches('.');
    let (named, reason) = match trimmed.strip_prefix(&format!("{target} ")) {
        Some(rest) => (target.as_str(), format!("it {rest}")),
        None => (name, trimmed.to_string()),
    };
    match outcome {
        EndOutcome::Failed => format!(
            "{opening_done}, but could not tell {named} to end {sign_in_noun}: {reason}. {} ends \
             on its own once unused for [server.auth] cli_token_idle_days.",
            super::workspace::sentence_start(sign_in_noun),
        ),
        EndOutcome::Unknown => format!(
            "{opening_done}, but could not confirm whether {named} ended {sign_in_noun}: \
             {reason}. If it did not, {sign_in_noun} ends on its own once unused for \
             [server.auth] cli_token_idle_days.",
        ),
    }
}

/// The error a sign-in or sign-out refusal means, decided from `x-dux-reason`
/// when given, else from the HTTP status alone.
fn sign_in_refused(name: &str, target: &str, reply: &Response) -> CliError {
    if let Some(answered) = super::stated::Answered::read(reply) {
        if answered.reason == Reason::AuthRequired {
            return CliError::new(Exit::Failed, reply_sentence(reply));
        }
        return refusal_for_reason(target, Some(name), reply, &answered);
    }
    if matches!(reply.status, 502..=504) {
        return CliError::new(Exit::NotRunning, reasonless_unavailable(target, reply));
    }
    if let Some(sentence) = reasonless_not_found(target, Some(name), reply) {
        return CliError::new(Exit::Failed, sentence);
    }
    CliError::new(Exit::Failed, reasonless_sentence(target, reply))
}

/// A saved sign-in may go only to the dux that issued it; the remote is asked
/// without it. A remote saved before dux had an id was never pinned and passes.
fn token_may_go(name: &str, remote: &Remote) -> Result<(), CliError> {
    let Some(pinned) = &remote.instance else {
        return Ok(());
    };
    let now = look(name, remote)?;
    let target = format!("{name} ({})", remote.url);
    match now.instance {
        Some(id) if &id == pinned => Ok(()),
        Some(_) => Err(CliError::new(
            Exit::Failed,
            format!("{target} is now a different dux"),
        )),
        None => Err(CliError::new(
            Exit::Failed,
            format!("{target} does not say which dux it is"),
        )),
    }
}

/// Whether a sign-out ended the sign-in on the remote, or the remote said it
/// had already ended there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logout {
    /// The remote ended the sign-in when it heard the request.
    Ended,
    /// The remote said the sign-in had already ended there.
    AlreadyEnded,
}

/// Ask the remote to end the sign-in `token`, once it is the dux that issued it.
///
/// # Errors
///
/// Fails when the remote cannot be reached, is not the dux that issued the token, or refuses to end
/// it.
pub fn logout(name: &str, remote: &Remote, token: &str) -> Result<Logout, CliError> {
    token_may_go(name, remote)?;
    let reply = end_sign_in(name, remote, token)?;
    let target = format!("{name} ({})", remote.url);
    if (200..300).contains(&reply.status) {
        Ok(Logout::Ended)
    } else if is_auth_required(&reply) {
        Ok(Logout::AlreadyEnded)
    } else {
        Err(sign_in_refused(name, &target, &reply))
    }
}

fn is_auth_required(reply: &Response) -> bool {
    super::stated::Answered::read(reply)
        .is_some_and(|answered| answered.reason == Reason::AuthRequired)
}

fn end_sign_in(name: &str, remote: &Remote, token: &str) -> Result<Response, CliError> {
    send(
        name,
        remote,
        &Request {
            method: Method::Post,
            path: "/api/v1/auth/cli-logout".to_string(),
            body: None,
            bearer: Some(token.to_string()),
            timeout: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::test_server::{FakeDux, Reply};

    #[test]
    fn a_sign_in_lost_after_it_was_sent_is_unknown_and_one_never_sent_is_not_running() {
        let (_fake, addr) = FakeDux::tcp(|_| Reply::Close);
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        };
        let lost = login("work", &remote, "right").unwrap_err();
        assert_eq!(lost.exit, Exit::Unknown, "{}", lost.message);
        assert!(
            lost.message.contains("whether it took effect is unknown"),
            "{}",
            lost.message
        );
        let lost = logout("work", &remote, "T0K").unwrap_err();
        assert_eq!(lost.exit, Exit::Unknown, "{}", lost.message);
        // A read that is lost changed nothing.
        assert_eq!(look("work", &remote).unwrap_err().exit, Exit::NotRunning);

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = free.local_addr().unwrap();
        drop(free);
        let nobody = Remote {
            url: format!("http://{closed}"),
            ..remote
        };
        let unreached = login("work", &nobody, "right").unwrap_err();
        assert_eq!(unreached.exit, Exit::NotRunning, "{}", unreached.message);
    }

    #[test]
    fn a_sign_in_returns_the_token_ends_the_one_it_replaces_and_a_wrong_password_gets_the_remote_sentence()
     {
        let (fake, addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":true,"required_here":true,"signed_in":false}"#,
            ),
            "/api/v1/auth/cli-login" if seen.body.contains(r#""password":"right""#) => {
                Reply::json(200, r#"{"token":"T0K","expires_at":null}"#)
            }
            "/api/v1/auth/cli-login" => Reply::with_headers(
                401,
                &[(crate::answer::REASON_HEADER, "wrong-password".to_string())],
                r#"{"error":"wrong_password","message":"That password is not right."}"#,
            ),
            "/api/v1/auth/cli-logout" if seen.header("authorization") == Some("Bearer BAD") => {
                Reply::with_headers(
                    500,
                    &[(crate::answer::REASON_HEADER, "failed".to_string())],
                    r#"{"message":"the session store is busy"}"#,
                )
            }
            "/api/v1/auth/cli-logout" if seen.header("authorization") == Some("Bearer GONE") => {
                Reply::with_headers(
                    401,
                    &[(crate::answer::REASON_HEADER, "auth-required".to_string())],
                    r#"{"error":"auth_required"}"#,
                )
            }
            "/api/v1/auth/cli-logout" => Reply::Raw("HTTP/1.1 204 No Content\r\n\r\n".into()),
            _ => Reply::json(404, "{}"),
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        };
        assert!(look("work", &remote).unwrap().password_set);

        let wrong = login("work", &remote, "nope").unwrap_err();
        assert_eq!(wrong.exit, Exit::Failed);
        assert_eq!(wrong.message, "That password is not right.");

        let signed_in = login("work", &remote, "right").unwrap();
        assert_eq!(signed_in.token, "T0K");
        assert_eq!(signed_in.old_sign_in_kept, None);
        let sign_in = fake
            .seen()
            .into_iter()
            .rfind(|s| s.path == "/api/v1/auth/cli-login")
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&sign_in.body).unwrap();
        assert_eq!(body["label"], "dux CLI");

        logout("work", &remote, "T0K").unwrap();
        assert_eq!(
            fake.seen().last().unwrap().header("authorization"),
            Some("Bearer T0K")
        );

        // Signing in again ends the sign-in it replaces, once the new one is issued.
        let again = Remote {
            token: Some("OLD".to_string()),
            ..remote.clone()
        };
        let signed_in = login("work", &again, "right").unwrap();
        assert_eq!(signed_in.token, "T0K");
        assert_eq!(signed_in.old_sign_in_kept, None);
        let last = fake.seen().last().unwrap().clone();
        assert_eq!(last.path, "/api/v1/auth/cli-logout");
        assert_eq!(last.header("authorization"), Some("Bearer OLD"));
        // An old sign-in the remote would not end is said, and the new one still comes back.
        let stuck = Remote {
            token: Some("BAD".to_string()),
            ..remote.clone()
        };
        let signed_in = login("work", &stuck, "right").unwrap();
        assert_eq!(signed_in.token, "T0K");
        let kept = signed_in.old_sign_in_kept.expect("a warning");
        assert!(kept.contains("the session store is busy"), "{kept}");
        assert!(kept.contains("cli_token_idle_days"), "{kept}");
        // One the remote no longer knows (a password change ended it) has nothing to end.
        let gone = Remote {
            token: Some("GONE".to_string()),
            ..remote.clone()
        };
        assert_eq!(
            login("work", &gone, "right").unwrap().old_sign_in_kept,
            None
        );
        // A wrong password leaves the old sign-in alone.
        let before = fake.seen().len();
        assert!(login("work", &again, "nope").is_err());
        assert!(
            fake.seen()[before..]
                .iter()
                .all(|seen| seen.path != "/api/v1/auth/cli-logout")
        );
    }

    #[test]
    fn too_many_sign_in_attempts_is_a_refusal_that_says_to_wait() {
        let (_fake, addr) = FakeDux::tcp(|seen| match seen.body.as_str() {
            body if body.contains("today") => Reply::with_headers(
                429,
                &[
                    (crate::answer::REASON_HEADER, "rate-limited".to_string()),
                    ("retry-after", "7".to_string()),
                ],
                r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#,
            ),
            body if body.contains("stated") => Reply::with_headers(
                429,
                &[
                    (crate::answer::REASON_HEADER, "rate-limited".to_string()),
                    ("retry-after", "1".to_string()),
                ],
                "",
            ),
            body if body.contains("no-retry") => Reply::with_headers(
                429,
                &[(crate::answer::REASON_HEADER, "rate-limited".to_string())],
                "",
            ),
            _ => Reply::with_headers(429, &[], ""),
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        };
        let today = login("work", &remote, "today").unwrap_err();
        assert_eq!(
            (today.exit, today.message.as_str()),
            (
                Exit::Refused,
                "Too many sign-in attempts from this address right now. Try again in 7 seconds."
            )
        );
        let stated = login("work", &remote, "stated").unwrap_err();
        assert_eq!(
            (stated.exit, stated.message.as_str()),
            (
                Exit::Refused,
                "work has had too many sign-in attempts; wait 1 second, then try again."
            )
        );
        let no_retry = login("work", &remote, "no-retry").unwrap_err();
        assert_eq!(
            (no_retry.exit, no_retry.message.as_str()),
            (
                Exit::Refused,
                "work has had too many sign-in attempts; wait a moment, then try again."
            )
        );
        let bare = login("work", &remote, "bare").unwrap_err();
        assert_eq!(bare.exit, Exit::Failed);
    }

    #[test]
    fn the_sign_in_keeps_the_dux_that_answered_it_and_refuses_one_that_changed_during_it() {
        let instance = std::sync::Arc::new(std::sync::Mutex::new("a"));
        let answers = std::sync::Arc::clone(&instance);
        let (_fake, addr) = FakeDux::tcp(move |seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                &format!(
                    r#"{{"password_set":true,"required_here":true,"signed_in":false,"instance":"{}"}}"#,
                    answers.lock().unwrap()
                ),
            ),
            _ => Reply::json(404, "{}"),
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        };
        let before = look("work", &remote).unwrap();
        assert_eq!(
            pin_after_login("work", &remote, &before)
                .unwrap()
                .as_deref(),
            Some("a")
        );
        *instance.lock().unwrap() = "b";
        let error = pin_after_login("work", &remote, &before).unwrap_err();
        assert_eq!(
            error.message,
            format!(
                "work (http://{addr}) became a different dux during the sign-in, so the sign-in \
                 was not kept; run \"dux remote login work\" again"
            )
        );
    }

    #[test]
    fn a_saved_sign_in_is_sent_only_to_the_dux_that_issued_it() {
        let (fake, addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":true,"required_here":true,"signed_in":false,"instance":"b"}"#,
            ),
            "/api/v1/auth/cli-login" => Reply::json(200, r#"{"token":"NEW","expires_at":null}"#),
            "/api/v1/auth/cli-logout" => Reply::Raw("HTTP/1.1 204 No Content\r\n\r\n".into()),
            _ => Reply::json(404, "{}"),
        });
        let pinned_elsewhere = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: Some("OLD".to_string()),
            instance: Some("a".to_string()),
        };
        let error = logout("work", &pinned_elsewhere, "OLD").unwrap_err();
        assert_eq!(
            error.message,
            format!("work (http://{addr}) is now a different dux")
        );
        let signed_in = login("work", &pinned_elsewhere, "right").unwrap();
        let kept = signed_in.old_sign_in_kept.as_deref().expect("warning");
        assert_eq!(
            kept,
            format!(
                "Signed in again, but could not tell work (http://{addr}) to end the previous \
                 sign-in: it is now a different dux. The previous sign-in ends on its own once \
                 unused for [server.auth] cli_token_idle_days."
            )
        );
        assert_eq!(kept.matches("work").count(), 1, "{kept}");
        assert!(!kept.contains("It ends on its own"), "{kept}");
        assert!(
            fake.seen()
                .iter()
                .all(|seen| seen.header("authorization") != Some("Bearer OLD")),
            "the old sign-in never went to the other dux"
        );

        // The dux that issued it is told, as before.
        let same = Remote {
            instance: Some("b".to_string()),
            ..pinned_elsewhere
        };
        logout("work", &same, "OLD").unwrap();
        assert_eq!(
            fake.seen().last().unwrap().header("authorization"),
            Some("Bearer OLD")
        );
    }

    #[test]
    fn a_gateway_page_is_a_dux_that_does_not_answer_yet() {
        let (_fake, addr) = FakeDux::tcp(|_| {
            Reply::Raw(
                "HTTP/1.1 503 X\r\ncontent-type: text/html\r\ncontent-length: 6\r\n\
                 connection: close\r\n\r\n<html>"
                    .into(),
            )
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        };
        let error = look("work", &remote).unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert_eq!(
            error.message,
            format!("work (http://{addr}) does not answer: HTTP status 503.")
        );
    }

    #[test]
    fn a_remote_that_does_not_answer_is_named() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let remote = Remote {
            url: format!("http://{closed}"),
            insecure: false,
            token: None,
            instance: None,
        };
        let error = login("work", &remote, "x").unwrap_err();
        assert_eq!(error.exit, Exit::NotRunning);
        assert!(
            error.message.starts_with("work (http://"),
            "{}",
            error.message
        );
    }

    type RefusalCase = (
        &'static str,
        u16,
        &'static [(&'static str, &'static str)],
        &'static str,
        Exit,
        &'static str,
    );

    fn assert_refusal_cases(kind: &str, cases: &[RefusalCase], call: impl Fn(&Remote) -> CliError) {
        for &(label, status, headers, body, want_exit, want_msg) in cases {
            let owned_headers: Vec<(&'static str, String)> = headers
                .iter()
                .map(|(k, v)| (*k, (*v).to_string()))
                .collect();
            let (_fake, addr) =
                FakeDux::tcp(move |_| Reply::with_headers(status, &owned_headers, body));
            let remote = Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: None,
                instance: None,
            };
            let err = call(&remote);
            assert_eq!(
                (err.exit, err.message.as_str()),
                (want_exit, want_msg),
                "{kind} {label}"
            );
        }
    }

    #[test]
    fn sign_in_and_status_answers_tell_the_truth_with_their_exit_codes() {
        use crate::answer::{REASON_HEADER as R, SUBJECT_HEADER as S};
        let blocked = "dux refuses requests from this address. Remove it from [server.auth] \
                       blocked_addresses in config.toml and reload.";
        let broken_detail = "Sign-in is misconfigured on the server: session_idle_seconds must \
                             be at least 1. Fix [server.auth] in config.toml and reload.";
        let broken_plain = "Sign-in is misconfigured on the server. Fix [server.auth] in \
                            config.toml and reload.";
        let no_pw = "No password is set on this dux, so there is nothing to sign in to.";
        let wrong = "That password is not right.";
        let unknown_route = "That address is not one dux answers.";
        let refused_host = "This dux server does not serve the requested host. Add it to \
                            [server] allowed_hosts if it should.";
        let rate = "Too many sign-in attempts from this address right now. Try again in 7 seconds.";
        let auth_required = "A valid sign-in is required.";

        #[rustfmt::skip]
        let login_cases: &[RefusalCase] = &[
            ("signed out (reason)", 401, &[(R, "auth-required")], r#"{"error":"auth_required"}"#, Exit::Failed, auth_required),
            ("signed out with message (reason)", 401, &[(R, "auth-required")], r#"{"error":"auth_required","message":"Proxy sign-in required."}"#, Exit::Failed, "Proxy sign-in required."),
            ("banned (reason)", 403, &[(R, "blocked")], r#"{"error":"blocked"}"#, Exit::Failed, blocked),
            ("rate limited (reason)", 429, &[(R, "rate-limited"), ("retry-after", "7")], r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#, Exit::Refused, rate),
            ("wrong password (reason)", 401, &[(R, "wrong-password")], r#"{"error":"wrong_password","message":"That password is not right."}"#, Exit::Failed, wrong),
            ("wrong password without message (reason)", 401, &[(R, "wrong-password")], r#"{"error":"wrong_password"}"#, Exit::Failed, wrong),
            ("no password (reason)", 422, &[(R, "refused")], r#"{"error":"no_password","message":"No password is set on this dux, so there is nothing to sign in to."}"#, Exit::Failed, no_pw),
            ("broken config detail (reason)", 503, &[(R, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1"}"#, Exit::Failed, broken_detail),
            ("broken config detail with full stop (reason)", 503, &[(R, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1."}"#, Exit::Failed, broken_detail),
            ("broken config plain (reason)", 503, &[(R, "auth-config-invalid")], r#"{"error":"auth_config_invalid"}"#, Exit::Failed, broken_plain),
            ("unknown route (reason)", 404, &[(R, "unknown"), (S, "route")], r#"{"error":"unknown","message":"That address is not one dux answers."}"#, Exit::Failed, unknown_route),
            ("refused host (reason)", 403, &[(R, "forbidden")], r#"{"error":"forbidden","message":"This dux server does not serve the requested host. Add it to [server] allowed_hosts if it should."}"#, Exit::Failed, refused_host),
        ];
        assert_refusal_cases("login", login_cases, |remote| {
            login("work", remote, "pw").unwrap_err()
        });

        // Reasonless login refusals name the remote and status, quoting a short plain body.
        for (label, status, headers, body, want_quote) in [
            (
                "rate limited (reasonless)",
                429u16,
                &[("retry-after", "7")][..],
                r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#,
                "Too many sign-in attempts from this address right now. Try again in 7 seconds",
            ),
            (
                "refused host (reasonless plain)",
                403u16,
                &[][..],
                "this dux server does not serve the requested host",
                "this dux server does not serve the requested host",
            ),
        ] {
            let owned: Vec<(&'static str, String)> = headers
                .iter()
                .map(|(k, v)| (*k, (*v).to_string()))
                .collect();
            let (_fake, addr) = FakeDux::tcp(move |_| Reply::with_headers(status, &owned, body));
            let remote = Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: None,
                instance: None,
            };
            let err = login("work", &remote, "pw").unwrap_err();
            assert_eq!(
                (err.exit, err.message.as_str()),
                (
                    Exit::Failed,
                    format!(
                        "work (http://{addr}) answered with HTTP status {status}. It said: \"{want_quote}\"."
                    )
                    .as_str()
                ),
                "login {label}"
            );
        }

        #[rustfmt::skip]
        let status_cases: &[RefusalCase] = &[
            ("banned (reason)", 403, &[(R, "blocked")], r#"{"error":"blocked"}"#, Exit::Failed, blocked),
            ("broken config (reason)", 503, &[(R, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1"}"#, Exit::Failed, broken_detail),
            ("unknown route (reason)", 404, &[(R, "unknown"), (S, "route")], r#"{"error":"unknown","message":"That address is not one dux answers."}"#, Exit::Failed, unknown_route),
            ("refused host (reason)", 403, &[(R, "forbidden")], r#"{"error":"forbidden","message":"This dux server does not serve the requested host. Add it to [server] allowed_hosts if it should."}"#, Exit::Failed, refused_host),
        ];
        assert_refusal_cases("look", status_cases, |remote| {
            look("work", remote).unwrap_err()
        });
    }

    #[test]
    fn a_reasonless_404_is_told_as_a_full_sentence_naming_the_remote_and_status() {
        let (_fake, addr) = FakeDux::tcp(|_| Reply::json(404, r#"{"error":"not_found"}"#));
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: Some("T0K".to_string()),
            instance: None,
        };
        let want_404 = format!(
            "work (http://{addr}) answered with HTTP status 404 and no dux reason; the address \
             may not be a dux, or it may be an older one. Check the remote's URL or update that \
             dux, then try again."
        );
        let look_err = look("work", &remote).unwrap_err();
        assert_eq!(
            (look_err.exit, look_err.message.as_str()),
            (
                Exit::Failed,
                format!("work (http://{addr}) answers, but not as dux (HTTP status 404).").as_str()
            ),
            "look bare 404 json"
        );
        for (kind, err) in [
            ("login", login("work", &remote, "pw").unwrap_err()),
            ("logout", logout("work", &remote, "T0K").unwrap_err()),
        ] {
            assert_eq!(
                (err.exit, err.message.as_str()),
                (Exit::Failed, want_404.as_str()),
                "{kind} bare 404 json"
            );
        }

        // Plain-text 404 body is also wrapped in dux's sentence and quoted.
        let (_plain_404, plain_addr) = FakeDux::tcp(|_| Reply::with_headers(404, &[], "Not Found"));
        let plain_remote = Remote {
            url: format!("http://{plain_addr}"),
            insecure: false,
            token: Some("T0K".to_string()),
            instance: None,
        };
        let plain_want = format!(
            "work (http://{plain_addr}) answered with HTTP status 404 and no dux reason; the \
             address may not be a dux, or it may be an older one. It said: \"Not Found\". Check \
             the remote's URL or update that dux, then try again."
        );
        for (kind, err) in [
            ("login", login("work", &plain_remote, "pw").unwrap_err()),
            ("logout", logout("work", &plain_remote, "T0K").unwrap_err()),
        ] {
            assert_eq!(
                (err.exit, err.message.as_str()),
                (Exit::Failed, plain_want.as_str()),
                "{kind} plain 404"
            );
        }

        let (_fake_ord, ord_addr) = FakeDux::tcp(|seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":true,"required_here":true,"signed_in":true}"#,
            ),
            "/api/v1/build" => Reply::json(200, r#"{"version":"v1.2.3","process":"p","api":1}"#),
            _ => Reply::json(404, r#"{"error":"not_found"}"#),
        });
        let ord_remote = Remote {
            url: format!("http://{ord_addr}"),
            insecure: false,
            token: Some("T0K".to_string()),
            instance: None,
        };
        let client = crate::client::connect::connect(
            &crate::client::connect::Target::Remote {
                name: "work".into(),
                remote: ord_remote,
            },
            std::path::Path::new("/nonexistent/dux.lock"),
        )
        .expect("connect for ordinary 404");
        let ord_err = client
            .get_json::<serde_json::Value>("/api/v1/projects")
            .unwrap_err();
        assert_eq!(
            (ord_err.exit, ord_err.message.as_str()),
            (
                Exit::Failed,
                format!(
                    "work (http://{ord_addr}) answered with HTTP status 404 and no dux reason; \
                     the address may not be a dux, or it may be an older one. Check the remote's \
                     URL or update that dux, then try again."
                )
                .as_str()
            )
        );
    }

    #[test]
    fn logout_treats_auth_required_as_already_ended() {
        use crate::answer::REASON_HEADER as R;
        let (_fake, addr) = FakeDux::tcp(move |seen| match seen.path.as_str() {
            "/api/v1/auth/cli-logout" => Reply::with_headers(
                401,
                &[(R, "auth-required".to_string())],
                r#"{"error":"auth_required"}"#,
            ),
            _ => Reply::json(404, "{}"),
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: Some("EXPIRED".to_string()),
            instance: None,
        };
        assert_eq!(logout("work", &remote, "EXPIRED"), Ok(Logout::AlreadyEnded));

        // Without x-dux-reason, a 401 is not assumed to be dux's auth-required.
        let (_fake2, addr2) = FakeDux::tcp(move |seen| match seen.path.as_str() {
            "/api/v1/auth/cli-logout" => Reply::json(401, r#"{"error":"auth_required"}"#),
            _ => Reply::json(404, "{}"),
        });
        let remote2 = Remote {
            url: format!("http://{addr2}"),
            ..remote
        };
        assert_eq!(
            logout("work", &remote2, "EXPIRED").unwrap_err().exit,
            Exit::Failed
        );
    }

    type ExitCase = (
        &'static str,
        u16,
        &'static [(&'static str, &'static str)],
        &'static str,
        Exit,
        Exit,
    );

    fn assert_exit_case(case: ExitCase) {
        use crate::client::connect::{Target, connect};

        let (label, status, headers, body, want_exit, want_change_exit) = case;
        let owned: Vec<(&'static str, String)> = headers
            .iter()
            .map(|(k, v)| (*k, (*v).to_string()))
            .collect();
        let (_fake, addr) = FakeDux::tcp(move |seen| match seen.path.as_str() {
            "/api/v1/auth/status" => Reply::json(
                200,
                r#"{"password_set":true,"required_here":true,"signed_in":true}"#,
            ),
            "/api/v1/build" => Reply::json(200, r#"{"version":"v1.2.3","process":"p","api":1}"#),
            _ => Reply::with_headers(status, &owned, body),
        });
        let remote = Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: Some("T0K".to_string()),
            instance: None,
        };
        let unreachable_msg = if body.starts_with('{') || body.starts_with('<') || body.is_empty() {
            format!("work (http://{addr}) does not answer: HTTP status {status}.")
        } else {
            format!(
                "work (http://{addr}) does not answer: HTTP status {status}. It said: \"{}\".",
                body.trim_end_matches('.')
            )
        };

        let client = connect(
            &Target::Remote {
                name: "work".into(),
                remote: remote.clone(),
            },
            std::path::Path::new("/nonexistent/dux.lock"),
        )
        .expect("connect for ordinary command");

        for (kind, err) in [
            ("login", login("work", &remote, "pw").unwrap_err()),
            ("logout", logout("work", &remote, "T0K").unwrap_err()),
            (
                "read",
                client
                    .get_json::<serde_json::Value>("/api/v1/projects")
                    .unwrap_err(),
            ),
        ] {
            assert_eq!(err.exit, want_exit, "{kind} {label}: {}", err.message);
            if want_exit == Exit::NotRunning {
                assert_eq!(err.message, unreachable_msg, "{kind} {label}");
            }
        }

        let change_err = client
            .change(Method::Post, "/api/v1/sessions/a1/kill", None)
            .unwrap_err();
        assert_eq!(
            change_err.exit, want_change_exit,
            "change {label}: {}",
            change_err.message
        );
        match want_change_exit {
            Exit::Unknown => {
                for needle in [
                    format!("server error {status}"),
                    "whether the change was made is unknown".to_string(),
                    "Check before running it again.".to_string(),
                ] {
                    assert!(
                        change_err.message.contains(&needle),
                        "change {label} missing {needle:?}: {}",
                        change_err.message
                    );
                }
            }
            Exit::NotRunning => assert_eq!(change_err.message, unreachable_msg, "change {label}"),
            _ => {}
        }
    }

    #[test]
    fn exit_codes_agree_across_login_logout_and_ordinary_commands() {
        use crate::answer::REASON_HEADER as R;

        #[rustfmt::skip]
        let cases: &[ExitCase] = &[
            ("broken auth config (503 reason)", 503, &[(R, "auth-config-invalid")], r#"{"error":"auth_config_invalid","detail":"bad hash"}"#, Exit::Failed, Exit::Failed),
            ("reasonless 503 with auth json (not running)", 503, &[], r#"{"error":"auth_config_invalid","detail":"bad hash"}"#, Exit::NotRunning, Exit::NotRunning),
            ("reasonless 502 (read/auth not running, change unknown)", 502, &[], "Bad Gateway", Exit::NotRunning, Exit::Unknown),
            ("reasonless 503 (not running for reads, auth, and changes)", 503, &[], "Service Unavailable", Exit::NotRunning, Exit::NotRunning),
            ("reasonless 504 (read/auth not running, change unknown)", 504, &[], "Gateway Timeout", Exit::NotRunning, Exit::Unknown),
            ("banned (403 reason)", 403, &[(R, "blocked")], r#"{"error":"blocked"}"#, Exit::Failed, Exit::Failed),
            ("rate limited (429 reason)", 429, &[(R, "rate-limited"), ("retry-after", "5")], r#"{"error":"rate_limited","retry_after_seconds":5,"message":"Too many sign-in attempts."}"#, Exit::Refused, Exit::Refused),
            ("wrong password (401 reason)", 401, &[(R, "wrong-password")], r#"{"error":"wrong_password","message":"That password is not right."}"#, Exit::Failed, Exit::Failed),
        ];
        for &case in cases {
            assert_exit_case(case);
        }

        // Reasonless 502/503/504 on /api/v1/auth/status (plain text, not HTML) also exits 4.
        for status in [502, 503, 504] {
            let (_fake, addr) = FakeDux::tcp(move |_| Reply::with_headers(status, &[], "proxy"));
            let remote = Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: None,
                instance: None,
            };
            let err = look("work", &remote).unwrap_err();
            assert_eq!(err.exit, Exit::NotRunning, "look {status}: {}", err.message);
            assert_eq!(
                err.message,
                format!(
                    "work (http://{addr}) does not answer: HTTP status {status}. It said: \"proxy\"."
                )
            );
        }
    }
}
