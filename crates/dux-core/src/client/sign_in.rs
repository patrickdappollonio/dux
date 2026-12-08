//! Signing the command line in to a remote dux and out again. A sign-in is a
//! CLI token the remote issues for its password; it is kept in
//! `remotes.toml` and sent as a bearer token with every request.

use super::connect::{
    answered_for_legacy_reason, legacy_json_reason, rate_limited_error, refusal_for_reason,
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
                         took effect is unknown: {why}",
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
            format!(
                "{name} ({}) became a different dux during the sign-in, so the sign-in was not \
                 kept; run \"dux remote login {name}\" again",
                remote.url
            ),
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
        let why = match ended {
            Ok(reply)
                if (200..300).contains(&reply.status)
                    || super::stated::Answered::read(&reply)
                        .is_some_and(|answered| answered.reason == Reason::AuthRequired)
                    || (super::stated::Answered::read(&reply).is_none()
                        && (legacy_json_reason(&reply) == Some(Reason::AuthRequired)
                            || reply.status == 401)) =>
            {
                return None;
            }
            Ok(reply) => reply_sentence(&reply),
            Err(error) => error.message,
        };
        Some(format!(
            "Signed in again, but could not tell {name} to end the previous sign-in: {}. It \
             ends on its own once it goes unused for [server.auth] cli_token_idle_days.",
            why.trim_end_matches('.')
        ))
    });
    Ok(SignedIn {
        token,
        old_sign_in_kept,
    })
}

/// The error a sign-in or sign-out refusal means, decided from `x-dux-reason`
/// when given, else from the JSON `error` code, else from the HTTP status.
fn sign_in_refused(name: &str, target: &str, reply: &Response) -> CliError {
    if let Some(answered) = super::stated::Answered::read(reply) {
        return refusal_for_reason(target, Some(name), reply, &answered);
    }
    if let Some(reason) = legacy_json_reason(reply) {
        return refusal_for_reason(
            target,
            Some(name),
            reply,
            &answered_for_legacy_reason(reason, reply),
        );
    }
    if reply.status == 429 {
        return rate_limited_error(name, reply);
    }
    if matches!(reply.status, 502 | 503 | 504) {
        return CliError::new(
            Exit::NotRunning,
            format!("{target} does not answer: HTTP status {}", reply.status),
        );
    }
    CliError::new(Exit::Failed, reply_sentence(reply))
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

/// Ask the remote to end the sign-in `token`, once it is the dux that issued it.
///
/// # Errors
///
/// Fails when the remote cannot be reached, is not the dux that issued the token, or refuses to end
/// it.
pub fn logout(name: &str, remote: &Remote, token: &str) -> Result<(), CliError> {
    token_may_go(name, remote)?;
    let reply = end_sign_in(name, remote, token)?;
    let target = format!("{name} ({})", remote.url);
    if (200..300).contains(&reply.status) {
        Ok(())
    } else {
        Err(sign_in_refused(name, &target, &reply))
    }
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
            "/api/v1/auth/cli-login" => Reply::json(
                401,
                r#"{"error":"wrong_password","message":"That password is not right."}"#,
            ),
            "/api/v1/auth/cli-logout" if seen.header("authorization") == Some("Bearer BAD") => {
                Reply::json(500, r#"{"message":"the session store is busy"}"#)
            }
            "/api/v1/auth/cli-logout" if seen.header("authorization") == Some("Bearer GONE") => {
                Reply::json(401, r#"{"error":"auth_required"}"#)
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
                &[("retry-after", "7".to_string())],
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
        let bare = login("work", &remote, "bare").unwrap_err();
        assert_eq!(
            (bare.exit, bare.message.as_str()),
            (
                Exit::Refused,
                "work has had too many sign-in attempts; wait a moment, then try again."
            )
        );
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
        assert_eq!(
            signed_in.old_sign_in_kept.as_deref(),
            Some(
                format!(
                    "Signed in again, but could not tell work to end the previous sign-in: work \
                     (http://{addr}) is now a different dux. It ends on its own once it goes \
                     unused for [server.auth] cli_token_idle_days."
                )
                .as_str()
            )
        );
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
            format!("work (http://{addr}) does not answer: HTTP status 503")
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

    /// Every gate and sign-in refusal the server sends — with `x-dux-reason` and
    /// in its legacy JSON-code / plain-text form — tells the person the truth
    /// with its expected exit code, on login, logout and status alike.
    #[test]
    fn sign_in_and_status_answers_tell_the_truth_with_their_exit_codes() {
        use crate::answer::{REASON_HEADER, SUBJECT_HEADER};
        let blocked_msg = "dux refuses requests from this address. Remove it from [server.auth] \
                           blocked_addresses in config.toml and reload.";
        let broken_detail_msg = "Sign-in is misconfigured on the server: session_idle_seconds must \
                                 be at least 1. Fix [server.auth] in config.toml and reload.";
        let broken_plain_msg = "Sign-in is misconfigured on the server. Fix [server.auth] in \
                                config.toml and reload.";
        let no_pw_msg = "No password is set on this dux, so there is nothing to sign in to.";
        let wrong_msg = "That password is not right.";
        let unknown_route_msg = "That address is not one dux answers.";
        let refused_host_msg = "This dux server does not serve the requested host. Add it to \
                                [server] allowed_hosts if it should.";
        let rate_msg = "Too many sign-in attempts from this address right now. Try again in 7 \
                        seconds.";
        let sign_in_needed = "work asks for its password; run \"dux remote login work\"";

        type Case = (
            &'static str,
            u16,
            Vec<(&'static str, &'static str)>,
            &'static str,
            Exit,
            &'static str,
        );

        let login_cases: Vec<Case> = vec![
            (
                "signed out (reason)",
                401,
                vec![(REASON_HEADER, "auth-required")],
                r#"{"error":"auth_required"}"#,
                Exit::PasswordNeeded,
                sign_in_needed,
            ),
            (
                "signed out (json code)",
                401,
                vec![],
                r#"{"error":"auth_required"}"#,
                Exit::PasswordNeeded,
                sign_in_needed,
            ),
            (
                "banned (reason)",
                403,
                vec![(REASON_HEADER, "blocked")],
                r#"{"error":"blocked"}"#,
                Exit::Failed,
                blocked_msg,
            ),
            (
                "banned (json code)",
                403,
                vec![],
                r#"{"error":"blocked"}"#,
                Exit::Failed,
                blocked_msg,
            ),
            (
                "rate limited (reason)",
                429,
                vec![(REASON_HEADER, "rate-limited"), ("retry-after", "7")],
                r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#,
                Exit::Refused,
                rate_msg,
            ),
            (
                "rate limited (json code)",
                429,
                vec![("retry-after", "7")],
                r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#,
                Exit::Refused,
                rate_msg,
            ),
            (
                "wrong password (reason)",
                401,
                vec![(REASON_HEADER, "wrong-password")],
                r#"{"error":"wrong_password","message":"That password is not right."}"#,
                Exit::Failed,
                wrong_msg,
            ),
            (
                "wrong password (json code)",
                401,
                vec![],
                r#"{"error":"wrong_password"}"#,
                Exit::Failed,
                wrong_msg,
            ),
            (
                "no password (reason)",
                422,
                vec![(REASON_HEADER, "refused")],
                r#"{"error":"no_password","message":"No password is set on this dux, so there is nothing to sign in to."}"#,
                Exit::Failed,
                no_pw_msg,
            ),
            (
                "no password (legacy 409 json code)",
                409,
                vec![],
                r#"{"error":"no_password","message":"No password is set on this dux, so there is nothing to sign in to."}"#,
                Exit::Failed,
                no_pw_msg,
            ),
            (
                "broken config with detail (reason)",
                503,
                vec![(REASON_HEADER, "auth-config-invalid")],
                r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1"}"#,
                Exit::Failed,
                broken_detail_msg,
            ),
            (
                "broken config without detail (reason)",
                503,
                vec![(REASON_HEADER, "auth-config-invalid")],
                r#"{"error":"auth_config_invalid"}"#,
                Exit::Failed,
                broken_plain_msg,
            ),
            (
                "broken config (json code)",
                503,
                vec![],
                r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1"}"#,
                Exit::Failed,
                broken_detail_msg,
            ),
            (
                "unknown route (reason)",
                404,
                vec![(REASON_HEADER, "unknown"), (SUBJECT_HEADER, "route")],
                r#"{"error":"unknown","message":"That address is not one dux answers."}"#,
                Exit::Failed,
                unknown_route_msg,
            ),
            (
                "unknown route (json code)",
                404,
                vec![],
                r#"{"error":"not_found"}"#,
                Exit::Failed,
                unknown_route_msg,
            ),
            (
                "refused host (reason)",
                403,
                vec![(REASON_HEADER, "forbidden")],
                r#"{"error":"forbidden","message":"This dux server does not serve the requested host. Add it to [server] allowed_hosts if it should."}"#,
                Exit::Failed,
                refused_host_msg,
            ),
            (
                "refused host (legacy plain text)",
                403,
                vec![],
                "this dux server does not serve the requested host",
                Exit::Failed,
                "this dux server does not serve the requested host",
            ),
        ];

        for (label, status, headers, body, want_exit, want_msg) in login_cases {
            let owned_headers: Vec<(&'static str, String)> = headers
                .iter()
                .map(|(k, v)| (*k, (*v).to_string()))
                .collect();
            let (_fake, addr) = FakeDux::tcp(move |_| {
                Reply::with_headers(status, &owned_headers, body)
            });
            let remote = Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: None,
                instance: None,
            };
            let err = login("work", &remote, "pw").unwrap_err();
            assert_eq!(
                (err.exit, err.message.as_str()),
                (want_exit, want_msg),
                "login {label}"
            );
        }

        // The status check (`look` / `read_auth_status`) also reads banned,
        // broken config, unknown route and refused Host as dux refusals.
        let status_cases: Vec<Case> = vec![
            (
                "banned (reason)",
                403,
                vec![(REASON_HEADER, "blocked")],
                r#"{"error":"blocked"}"#,
                Exit::Failed,
                blocked_msg,
            ),
            (
                "broken config (reason)",
                503,
                vec![(REASON_HEADER, "auth-config-invalid")],
                r#"{"error":"auth_config_invalid","detail":"session_idle_seconds must be at least 1"}"#,
                Exit::Failed,
                broken_detail_msg,
            ),
            (
                "unknown route (reason)",
                404,
                vec![(REASON_HEADER, "unknown"), (SUBJECT_HEADER, "route")],
                r#"{"error":"unknown","message":"That address is not one dux answers."}"#,
                Exit::Failed,
                unknown_route_msg,
            ),
            (
                "refused host (reason)",
                403,
                vec![(REASON_HEADER, "forbidden")],
                r#"{"error":"forbidden","message":"This dux server does not serve the requested host. Add it to [server] allowed_hosts if it should."}"#,
                Exit::Failed,
                refused_host_msg,
            ),
        ];
        for (label, status, headers, body, want_exit, want_msg) in status_cases {
            let owned_headers: Vec<(&'static str, String)> = headers
                .iter()
                .map(|(k, v)| (*k, (*v).to_string()))
                .collect();
            let (_fake, addr) = FakeDux::tcp(move |_| {
                Reply::with_headers(status, &owned_headers, body)
            });
            let remote = Remote {
                url: format!("http://{addr}"),
                insecure: false,
                token: None,
                instance: None,
            };
            let err = look("work", &remote).unwrap_err();
            assert_eq!(
                (err.exit, err.message.as_str()),
                (want_exit, want_msg),
                "look {label}"
            );
        }
    }
}
