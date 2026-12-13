//! Refreshing an agent's pull request information on request, through a
//! stand-in `gh`: the keyed busy and its final, the one refresh per agent, the
//! refusals, and the rows the answer leaves on screen.

use std::time::Duration;

use super::test_support::{sample_project, sample_session, sample_standalone_session, test_engine};
use super::{Engine, EventReaction, InFlightKey, StatusUpdate};
use crate::gh::GithubHostPolicy;
use crate::gh::probe_test_support::stand_in_gh;
use crate::model::{GhStatus, PrState};
use crate::statusline::StatusTone;
use crate::worker::WorkerEvent;

const HOST: &str = "dux-stand-in.invalid";

/// An engine with a managed agent `s1` and a standalone agent `sa1` that has
/// pull request #77 attached, open and titled "Attached", with `gh` usable.
fn engine_with_an_attached_pull_request()
-> (Engine, crate::test_scratch::ScratchDir, tempfile::TempDir) {
    let (mut engine, tmp) = test_engine();
    let folder = tempfile::tempdir().expect("folder");
    engine.projects.push(sample_project("p1", "/tmp/p1"));
    engine.sessions.push(sample_session("s1", "p1", "b1"));
    engine.sessions.push(sample_standalone_session(
        "sa1",
        folder.path().to_string_lossy().as_ref(),
    ));
    engine.github_integration_enabled = true;
    engine.gh_status = GhStatus::Available;
    engine.set_github_host_policy(GithubHostPolicy::Hosts([HOST.to_string()].into()));
    engine
        .apply_pr_attach("sa1", HOST, "acme/repo", 77, "Attached", "OPEN", "")
        .expect("attach");
    engine.update_pr_sync_sessions();
    (engine, tmp, folder)
}

/// Point `gh` at a stand-in whose `api` call answers that #77 is merged and
/// titled `title`.
fn gh_answers_merged(engine: &mut Engine, dir: &std::path::Path, title: &str) {
    let json = format!(
        r#"{{"data":{{"rateLimit":{{"cost":1,"remaining":5000,"resetAt":"2026-12-07T00:00:00Z"}},"r0":{{"q0_num":{{"number":77,"state":"MERGED","isDraft":false,"title":"{title}","url":"https://{HOST}/acme/repo/pull/77","headRefName":"feature","mergedAt":"2026-12-06T00:00:00Z","repository":{{"nameWithOwner":"acme/repo"}}}}}}}}}}"#
    );
    let body = format!("case \"$1\" in\n  api) printf '%s' '{json}' ;;\n  *) exit 1 ;;\nesac\n");
    engine.gh_probe.program = stand_in_gh(dir, &body).into();
}

/// Every status a reaction carries, in order.
fn statuses(reaction: EventReaction) -> Vec<StatusUpdate> {
    match reaction {
        EventReaction::Status(update) => vec![update],
        EventReaction::Multi(all) => all.into_iter().flat_map(statuses).collect(),
        _ => Vec::new(),
    }
}

/// Process worker events until the refresh for `session_id` lands, and hand
/// back what processing it reacted with.
fn until_refreshed(engine: &mut Engine, session_id: &str) -> EventReaction {
    loop {
        let event = engine
            .worker_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the refresh must answer");
        let ours = matches!(
            &event,
            WorkerEvent::PullRequestsRefreshed { session_id: id, .. } if id == session_id
        );
        let reaction = engine.process_worker_event(event);
        if ours {
            return reaction;
        }
    }
}

#[test]
fn a_refresh_shows_what_github_answered_and_ends_its_busy_under_the_same_key() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    gh_answers_merged(&mut engine, folder.path(), "Merged since");

    let busy = engine
        .refresh_pull_requests("sa1")
        .expect("a refresh starts");
    assert_eq!(busy.tone, StatusTone::Busy);
    let key = busy.key.clone().expect("the busy is keyed");
    assert!(
        engine.status_op_is_live(&key),
        "the busy's key is registered live"
    );

    let again = engine
        .refresh_pull_requests("sa1")
        .expect("asking again is answered, not refused");
    assert_ne!(
        again.tone,
        StatusTone::Busy,
        "a second refresh must not start"
    );
    assert!(
        again.message.contains("already"),
        "it says one is running: {}",
        again.message
    );

    let finals = statuses(until_refreshed(&mut engine, "sa1"));
    let done = finals
        .iter()
        .find(|s| s.key.as_deref() == Some(key.as_str()))
        .expect("the final carries the busy's key");
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    let shown = engine.shown_pr("sa1").expect("the pull request stays");
    assert_eq!(shown.state, PrState::Merged);
    assert_eq!(shown.title, "Merged since");
    assert!(
        !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
        "the check's guard is released"
    );

    // Nothing changed this time, which the final still confirms.
    let busy = engine
        .refresh_pull_requests("sa1")
        .expect("a second refresh");
    let key = busy.key.expect("keyed");
    let finals = statuses(until_refreshed(&mut engine, "sa1"));
    let done = finals
        .iter()
        .find(|s| s.key.as_deref() == Some(key.as_str()))
        .expect("the final carries the busy's key");
    assert_eq!(done.tone, StatusTone::Info);
    assert!(done.message.contains("nothing changed"), "{}", done.message);
}

#[test]
fn a_refresh_that_gh_cannot_answer_ends_in_an_error_that_says_what_to_do() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();

    let busy = engine
        .refresh_pull_requests("sa1")
        .expect("a refresh starts");
    let key = busy.key.expect("keyed");
    let finals = statuses(until_refreshed(&mut engine, "sa1"));
    let done = finals
        .iter()
        .find(|s| s.key.as_deref() == Some(key.as_str()))
        .expect("the final carries the busy's key");
    assert_eq!(done.tone, StatusTone::Error);
    assert!(done.message.contains("try again"), "{}", done.message);
    assert_eq!(
        engine.shown_pr("sa1").map(|pr| pr.title.as_str()),
        Some("Attached"),
        "what the agent knew stands"
    );
}

#[test]
fn a_refresh_is_refused_with_a_sentence_when_github_cannot_be_asked() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();

    engine.github_integration_enabled = false;
    let off = engine
        .refresh_pull_requests("sa1")
        .expect_err("integration off refuses");
    assert!(off.to_string().contains("integration"), "{off}");

    engine.github_integration_enabled = true;
    engine.gh_status = GhStatus::NotInstalled;
    let missing = engine
        .refresh_pull_requests("sa1")
        .expect_err("no gh refuses");
    assert!(missing.to_string().contains("gh"), "{missing}");
    assert!(
        !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
        "a refusal starts nothing"
    );
}

#[test]
fn a_standalone_agent_without_pull_requests_has_no_refresh() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    engine.sessions.push(sample_standalone_session(
        "sa2",
        folder.path().to_string_lossy().as_ref(),
    ));
    assert!(engine.pull_request_refresh_offered("sa1"));
    assert!(engine.pull_request_refresh_offered("s1"));
    assert!(!engine.pull_request_refresh_offered("sa2"));
    assert!(engine.refresh_pull_requests("sa2").is_err());
}

#[test]
fn a_refresh_asked_during_a_background_check_waits_for_it_then_runs() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    gh_answers_merged(&mut engine, folder.path(), "After the wait");
    engine.mark_in_flight(InFlightKey::PrCheck("sa1".to_string()));

    let busy = engine
        .refresh_pull_requests("sa1")
        .expect("a refresh waits");
    assert_eq!(busy.tone, StatusTone::Busy);
    let key = busy.key.expect("keyed");

    // The background check ends; the refresh then asks GitHub itself.
    let _ = engine.process_worker_event(WorkerEvent::PrCheckAborted("sa1".to_string()));
    let finals = statuses(until_refreshed(&mut engine, "sa1"));
    assert!(
        finals
            .iter()
            .any(|s| s.key.as_deref() == Some(key.as_str()) && s.tone == StatusTone::Info),
        "{finals:?}"
    );
    assert_eq!(
        engine.shown_pr("sa1").map(|pr| pr.title.as_str()),
        Some("After the wait")
    );
}
