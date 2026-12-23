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
    gh_answers_state(engine, dir, "MERGED", title);
}

/// Point `gh` at a stand-in whose `api` call answers that #77 is in `state`
/// and titled `title`.
fn gh_answers_state(engine: &mut Engine, dir: &std::path::Path, state: &str, title: &str) {
    let json = format!(
        r#"{{"data":{{"rateLimit":{{"cost":1,"remaining":5000,"resetAt":"2026-12-07T00:00:00Z"}},"r0":{{"q0_num":{{"number":77,"state":"{state}","isDraft":false,"title":"{title}","url":"https://{HOST}/acme/repo/pull/77","headRefName":"feature","mergedAt":"2026-12-06T00:00:00Z","repository":{{"nameWithOwner":"acme/repo"}}}}}}}}}}"#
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

    // Open again with the same title: GitHub answers and nothing changed, which
    // the final still confirms.
    for row in engine.agent_prs.get_mut("sa1").expect("rows") {
        row.state = PrState::Open;
    }
    gh_answers_state(&mut engine, folder.path(), "OPEN", "Merged since");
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
    assert!(!engine.pull_request_refresh_offered("sa2"));
    assert!(engine.refresh_pull_requests("sa2").is_err());
}

#[test]
fn a_managed_agent_has_a_refresh_only_once_dux_knows_its_github_repository() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    assert!(
        !engine.pull_request_refresh_offered("s1"),
        "no repository read for the project yet"
    );
    let refused = engine
        .refresh_pull_requests("s1")
        .expect_err("nothing to ask about");
    assert!(
        refused.to_string().contains("GitHub repository"),
        "{refused}"
    );

    engine.pr_own_repos.insert("s1".to_string(), own_repo());
    assert!(engine.pull_request_refresh_offered("s1"));
}

#[test]
fn an_attach_still_resolving_takes_the_refresh_away() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    engine.mark_in_flight(InFlightKey::PrAttach("sa1".to_string()));
    assert!(!engine.pull_request_refresh_offered("sa1"));
    let refused = engine
        .refresh_pull_requests("sa1")
        .expect_err("an attach is resolving");
    assert!(refused.to_string().contains("attach"), "{refused}");
    assert!(
        !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
        "a refusal starts nothing"
    );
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

fn own_repo() -> crate::git::GitHubRemote {
    crate::git::GitHubRemote {
        host: HOST.to_string(),
        owner_repo: "acme/repo".to_string(),
    }
}

/// A real repository for the managed agent `s1` to work in, with `origin` set
/// to `remote` when one is given, and `s1` pointed at it.
fn give_s1_a_repository(engine: &mut Engine, remote: Option<&str>) -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("repository");
    let git = |args: &[&str]| {
        let out = crate::git::test_support::git_command()
            .args(args)
            .current_dir(repo.path())
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "b1"]);
    if let Some(remote) = remote {
        git(&["remote", "add", "origin", remote]);
    }
    let session = engine
        .sessions
        .iter_mut()
        .find(|s| s.id == "s1")
        .expect("s1");
    if let crate::model::AgentWorkspace::Managed(managed) = &mut session.workspace {
        managed.worktree_path = repo.path().to_string_lossy().into_owned();
    }
    engine.pr_own_repos.insert("s1".to_string(), own_repo());
    repo
}

/// Start a refresh of `session_id` and return the final that ends its busy.
fn refresh_to_the_end(engine: &mut Engine, session_id: &str) -> StatusUpdate {
    let busy = engine
        .refresh_pull_requests(session_id)
        .expect("a refresh starts");
    let key = busy.key.expect("keyed");
    ended_under(engine, session_id, &key)
}

fn ended_under(engine: &mut Engine, session_id: &str, key: &str) -> StatusUpdate {
    statuses(until_refreshed(engine, session_id))
        .into_iter()
        .find(|s| s.key.as_deref() == Some(key))
        .expect("the final carries the busy's key")
}

#[test]
fn a_refresh_with_no_github_remote_to_ask_says_it_asked_nothing() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    let _repo = give_s1_a_repository(&mut engine, None);
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();

    let done = refresh_to_the_end(&mut engine, "s1");
    assert_eq!(done.tone, StatusTone::Error, "{}", done.message);
    assert!(
        done.message.contains("asked GitHub nothing"),
        "{}",
        done.message
    );
    assert!(done.message.contains("origin"), "{}", done.message);
    assert!(!done.message.contains("Refreshed"), "{}", done.message);
}

#[test]
fn a_refresh_of_only_merged_pull_requests_says_it_asked_nothing() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    for row in engine.agent_prs.get_mut("sa1").expect("rows") {
        row.state = PrState::Merged;
        row.last_refreshed_at = Some(chrono::Utc::now());
    }
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();

    let done = refresh_to_the_end(&mut engine, "sa1");
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert!(
        done.message.contains("asked GitHub nothing"),
        "{}",
        done.message
    );
    assert!(done.message.contains("merged"), "{}", done.message);
    assert!(!done.message.contains("Refreshed"), "{}", done.message);
}

#[test]
fn a_refresh_of_a_pull_request_on_a_host_gh_does_not_serve_says_it_asked_nothing() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    engine.set_github_host_policy(GithubHostPolicy::Hosts(
        std::collections::BTreeSet::default(),
    ));
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();

    let done = refresh_to_the_end(&mut engine, "sa1");
    assert_eq!(done.tone, StatusTone::Error, "{}", done.message);
    assert!(
        done.message.contains("asked GitHub nothing"),
        "{}",
        done.message
    );
    assert!(done.message.contains(HOST), "{}", done.message);
    assert!(!done.message.contains("Refreshed"), "{}", done.message);
}

#[test]
fn a_refresh_that_github_rate_limits_warns_and_says_to_wait_for_the_limit() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    engine.gh_probe.program = stand_in_gh(
        folder.path(),
        "echo 'API rate limit exceeded for user' >&2; exit 1",
    )
    .into();

    let done = refresh_to_the_end(&mut engine, "sa1");
    assert_eq!(done.tone, StatusTone::Warning, "{}", done.message);
    assert!(done.message.contains("limiting"), "{}", done.message);
    assert!(done.message.contains("Wait"), "{}", done.message);
    assert!(done.message.contains(HOST), "{}", done.message);
}

#[test]
fn a_refresh_that_cannot_start_its_worker_says_the_check_stopped() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    engine.force_worker_spawn_failure = true;

    let done = refresh_to_the_end(&mut engine, "sa1");
    assert_eq!(done.tone, StatusTone::Error, "{}", done.message);
    assert!(
        done.message.contains("could not start a background worker"),
        "{}",
        done.message
    );
    assert!(
        !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
        "the check's guard is released"
    );
}

#[test]
fn a_refresh_whose_pull_requests_are_gone_before_it_starts_says_none_are_left() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    engine.mark_in_flight(InFlightKey::PrCheck("sa1".to_string()));
    let busy = engine.refresh_pull_requests("sa1").expect("waits");
    let key = busy.key.expect("keyed");

    engine.agent_prs.remove("sa1");
    engine.clear_in_flight(&InFlightKey::PrCheck("sa1".to_string()));
    engine.start_waiting_pr_refresh("sa1");

    let done = ended_under(&mut engine, "sa1", &key);
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert!(
        done.message.contains("no pull requests left"),
        "{}",
        done.message
    );
}

#[test]
fn a_refresh_whose_agent_is_removed_before_it_starts_says_it_stopped() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    engine.mark_in_flight(InFlightKey::PrCheck("sa1".to_string()));
    let busy = engine.refresh_pull_requests("sa1").expect("waits");
    let key = busy.key.expect("keyed");

    engine.sessions.retain(|s| s.id != "sa1");
    engine.clear_in_flight(&InFlightKey::PrCheck("sa1".to_string()));
    engine.start_waiting_pr_refresh("sa1");

    let done = ended_under(&mut engine, "sa1", &key);
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert!(done.message.contains("was removed"), "{}", done.message);
}

#[test]
fn a_refresh_waiting_for_a_background_check_starts_when_that_check_ends_with_its_answer() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    gh_answers_merged(&mut engine, folder.path(), "After the check");
    engine.mark_in_flight(InFlightKey::PrCheck("sa1".to_string()));
    let busy = engine.refresh_pull_requests("sa1").expect("waits");
    let key = busy.key.expect("keyed");

    let _ = engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
        crate::worker::PrStatusResult {
            session_id: "sa1".to_string(),
            asked_at: std::time::Instant::now(),
            answers: Vec::new(),
            asked: Vec::new(),
            own_repo: None,
        },
    ]));
    let done = ended_under(&mut engine, "sa1", &key);
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert_eq!(
        engine.shown_pr("sa1").map(|pr| pr.title.as_str()),
        Some("After the check")
    );
}

#[test]
fn a_refresh_of_a_managed_agent_finds_its_branchs_pull_request() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    let _repo = give_s1_a_repository(&mut engine, Some(&format!("https://{HOST}/acme/repo.git")));
    let json = format!(
        r#"{{"data":{{"rateLimit":{{"cost":1,"remaining":5000,"resetAt":"2026-12-07T00:00:00Z"}},"r0":{{"q0_ref":{{"associatedPullRequests":{{"nodes":[{{"number":12,"state":"OPEN","isDraft":false,"title":"Found by branch","createdAt":"2099-01-01T00:00:00Z","updatedAt":"2099-01-01T00:00:00Z","url":"https://{HOST}/acme/repo/pull/12","headRefName":"b1","mergedAt":null,"repository":{{"nameWithOwner":"acme/repo"}},"headRepository":{{"nameWithOwner":"acme/repo"}},"isCrossRepository":false}}]}}}}}}}}}}"#
    );
    let body = format!("case \"$1\" in\n  api) printf '%s' '{json}' ;;\n  *) exit 1 ;;\nesac\n");
    engine.gh_probe.program = stand_in_gh(folder.path(), &body).into();
    assert!(engine.shown_pr("s1").is_none());

    let done = refresh_to_the_end(&mut engine, "s1");
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert!(done.message.contains("Refreshed"), "{}", done.message);
    assert_eq!(
        engine.shown_pr("s1").map(|pr| pr.title.as_str()),
        Some("Found by branch")
    );
}

/// Every text segment of `done` that has `gh` standing as a bare word.
fn bare_gh(segments: Option<&[crate::prose::ProseSegment]>) -> Vec<String> {
    segments
        .expect("the sentence carries its segments")
        .iter()
        .filter_map(|segment| match segment {
            crate::prose::ProseSegment::Text(text) => Some(text.clone()),
            crate::prose::ProseSegment::Name { .. } => None,
        })
        .filter(|text| {
            text.split(|c: char| !c.is_alphanumeric())
                .any(|word| word == "gh")
        })
        .collect()
}

#[test]
fn the_refresh_endings_that_name_gh_show_it_as_a_chip() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    let _repo = give_s1_a_repository(&mut engine, None);
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();
    let no_remote = refresh_to_the_end(&mut engine, "s1");
    assert_eq!(bare_gh(no_remote.segments.as_deref()), Vec::<String>::new());

    engine.set_github_host_policy(GithubHostPolicy::Hosts(
        std::collections::BTreeSet::default(),
    ));
    let not_served = refresh_to_the_end(&mut engine, "sa1");
    assert!(not_served.message.contains(HOST), "{}", not_served.message);
    assert_eq!(
        bare_gh(not_served.segments.as_deref()),
        Vec::<String>::new()
    );

    engine.pr_own_repos.clear();
    let refused = engine
        .refresh_pull_requests("s1")
        .expect_err("no repository to ask about");
    let refused = crate::status_text::StatusText::from_error(&refused);
    assert!(
        refused.message().contains("origin"),
        "{}",
        refused.message()
    );
    assert_eq!(bare_gh(refused.segments()), Vec::<String>::new());
}

#[test]
fn a_managed_agent_is_told_why_github_cannot_be_asked_before_it_is_told_it_has_no_repository() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    // Turning the integration off empties what the refresh offer reads.
    engine.github_integration_enabled = false;
    engine.clear_agent_prs();
    engine.pr_own_repos.clear();
    let off = engine.refresh_pull_requests("s1").expect_err("off refuses");
    assert!(off.to_string().contains("ui.github_integration"), "{off}");

    engine.github_integration_enabled = true;
    for (status, says) in [
        (GhStatus::Unknown, "still checking"),
        (GhStatus::NotInstalled, "not installed"),
        (GhStatus::NotAuthenticated, "not signed in"),
        (GhStatus::Unreachable, "could not be reached"),
    ] {
        engine.gh_status = status;
        let refused = engine
            .refresh_pull_requests("s1")
            .expect_err("an unusable gh refuses")
            .to_string();
        assert!(refused.contains(says), "{status:?}: {refused}");
        assert!(!refused.contains("GitHub repository"), "{refused}");
    }

    engine.gh_status = GhStatus::Available;
    let refused = engine
        .refresh_pull_requests("s1")
        .expect_err("no repository")
        .to_string();
    assert!(refused.contains("GitHub repository"), "{refused}");
}

#[test]
fn a_refresh_whose_working_copy_goes_missing_while_it_waits_says_the_working_copy_is_missing() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    let _repo = give_s1_a_repository(&mut engine, None);
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();
    engine.mark_in_flight(InFlightKey::PrCheck("s1".to_string()));
    let busy = engine.refresh_pull_requests("s1").expect("waits");
    let key = busy.key.expect("keyed");

    engine
        .folder_repo_statuses
        .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);
    engine.clear_in_flight(&InFlightKey::PrCheck("s1".to_string()));
    engine.start_waiting_pr_refresh("s1");

    let done = ended_under(&mut engine, "s1", &key);
    assert!(
        done.message.contains("working copy") && done.message.contains("missing"),
        "{}",
        done.message
    );
    assert!(
        !done.message.contains("no pull requests left"),
        "{}",
        done.message
    );
}

#[test]
fn the_host_not_served_ending_does_not_claim_gh_has_no_account() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    engine.set_github_host_policy(GithubHostPolicy::Hosts(
        std::collections::BTreeSet::default(),
    ));
    engine.gh_probe.program = stand_in_gh(folder.path(), "exit 1").into();

    let done = refresh_to_the_end(&mut engine, "sa1");
    assert!(done.message.contains(HOST), "{}", done.message);
    assert!(
        !done.message.contains("no active account"),
        "it does not know why the host was skipped: {}",
        done.message
    );
}

/// A sync answer for `sa1` about #77, asked at `asked_at`, that says the pull
/// request is open and titled `title`.
fn answer_asked_at(asked_at: std::time::Instant, title: &str) -> WorkerEvent {
    WorkerEvent::PrStatusReady(vec![crate::worker::PrStatusResult {
        session_id: "sa1".to_string(),
        asked_at,
        answers: vec![crate::worker::PrSyncAnswer::Refreshed(
            crate::model::PrInfo {
                number: 77,
                state: PrState::Open,
                title: title.to_string(),
                host: HOST.to_string(),
                owner_repo: "acme/repo".to_string(),
                url: format!("https://{HOST}/acme/repo/pull/77"),
                head_branch: Some("feature".to_string()),
                ..Default::default()
            },
        )],
        asked: Vec::new(),
        own_repo: None,
    }])
}

fn shown_title(engine: &Engine) -> Option<String> {
    engine.shown_pr("sa1").map(|pr| pr.title.clone())
}

#[test]
fn an_answer_asked_before_one_already_applied_changes_nothing_and_a_later_one_applies() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    let base = std::time::Instant::now();
    let at = |secs| base + Duration::from_secs(secs);

    let _ = engine.process_worker_event(answer_asked_at(at(2), "Second"));
    assert_eq!(shown_title(&engine).as_deref(), Some("Second"));

    let _ = engine.process_worker_event(answer_asked_at(at(1), "First"));
    assert_eq!(
        shown_title(&engine).as_deref(),
        Some("Second"),
        "an answer asked earlier must not put older state back"
    );

    let _ = engine.process_worker_event(answer_asked_at(at(3), "Third"));
    assert_eq!(shown_title(&engine).as_deref(), Some("Third"));
}

#[test]
fn a_refresh_whose_answer_was_asked_before_a_newer_applied_one_still_ends_with_its_final() {
    let (mut engine, _tmp, folder) = engine_with_an_attached_pull_request();
    gh_answers_merged(&mut engine, folder.path(), "From the refresh");
    let busy = engine
        .refresh_pull_requests("sa1")
        .expect("a refresh starts");
    let key = busy.key.expect("keyed");

    // A background check asked after the refresh did and answers first.
    let later = std::time::Instant::now() + Duration::from_secs(3600);
    let _ = engine.process_worker_event(answer_asked_at(later, "From the check"));

    let done = ended_under(&mut engine, "sa1", &key);
    assert_eq!(done.tone, StatusTone::Info, "{}", done.message);
    assert_eq!(
        shown_title(&engine).as_deref(),
        Some("From the check"),
        "the refresh's older answer must not replace the newer one"
    );
    assert!(
        !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
        "the dropped answer still releases the check's guard"
    );
}

/// A result for `sa1` asked at `asked_at` that brought nothing back about #77,
/// the way a failed, rate-limited or skipped request does.
fn nothing_learned_asked_at(asked_at: std::time::Instant) -> WorkerEvent {
    WorkerEvent::PrStatusReady(vec![crate::worker::PrStatusResult {
        session_id: "sa1".to_string(),
        asked_at,
        answers: vec![crate::worker::PrSyncAnswer::Unanswered(
            crate::model::PrKey::new(HOST, "acme/repo", 77),
        )],
        asked: Vec::new(),
        own_repo: None,
    }])
}

#[test]
fn a_result_that_learned_nothing_does_not_drop_an_older_ask_arriving_after_it() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    let base = std::time::Instant::now();
    let at = |secs| base + Duration::from_secs(secs);

    let _ = engine.process_worker_event(nothing_learned_asked_at(at(2)));
    let _ = engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
        crate::worker::PrStatusResult {
            session_id: "sa1".to_string(),
            asked_at: at(3),
            answers: Vec::new(),
            asked: Vec::new(),
            own_repo: None,
        },
    ]));
    let _ = engine.process_worker_event(answer_asked_at(at(1), "From the slow check"));
    assert_eq!(
        shown_title(&engine).as_deref(),
        Some("From the slow check"),
        "an answer with information applies after later asks that learned nothing"
    );
}

#[test]
fn a_newer_answer_about_one_pull_request_does_not_drop_an_older_answer_about_another() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    let base = std::time::Instant::now();
    let at = |secs| base + Duration::from_secs(secs);
    let pull = |number: u64, title: &str| crate::model::PrInfo {
        number,
        state: PrState::Open,
        title: title.to_string(),
        host: HOST.to_string(),
        owner_repo: "acme/repo".to_string(),
        url: format!("https://{HOST}/acme/repo/pull/{number}"),
        head_branch: Some("feature".to_string()),
        ..Default::default()
    };
    let result = |asked_at, answers| {
        WorkerEvent::PrStatusReady(vec![crate::worker::PrStatusResult {
            session_id: "sa1".to_string(),
            asked_at,
            answers,
            asked: Vec::new(),
            own_repo: None,
        }])
    };

    // The newer sync answered for #77 and nothing for #78; the older one, which
    // arrives after it, answers for both.
    let _ = engine.process_worker_event(result(
        at(3),
        vec![
            crate::worker::PrSyncAnswer::Refreshed(pull(77, "Newer")),
            crate::worker::PrSyncAnswer::Unanswered(crate::model::PrKey::new(
                HOST,
                "acme/repo",
                78,
            )),
        ],
    ));
    let _ = engine.process_worker_event(result(
        at(1),
        vec![
            crate::worker::PrSyncAnswer::Refreshed(pull(77, "Older")),
            crate::worker::PrSyncAnswer::Found(pull(78, "Only the older one knew")),
        ],
    ));
    let rows = engine.agent_prs.get("sa1").cloned().unwrap_or_default();
    let title = |number| {
        rows.iter()
            .find(|row| row.number == number)
            .map(|row| row.title.clone())
    };
    assert_eq!(
        title(77).as_deref(),
        Some("Newer"),
        "newer information stands"
    );
    assert_eq!(
        title(78).as_deref(),
        Some("Only the older one knew"),
        "information the newer sync lacked still applies"
    );
}

/// A managed agent whose working copy is gone keeps the pull requests attached
/// to it refreshing, asked of the repository by number, with no branch read in
/// a folder that is not there; one with none attached is not enrolled at all.
#[test]
fn a_gone_working_copy_keeps_its_attached_pull_requests_refreshing_and_reads_no_branch() {
    let (mut engine, _tmp, _folder) = engine_with_an_attached_pull_request();
    engine.sessions.push(sample_session("s2", "p1", "b2"));
    engine
        .apply_pr_attach("s1", HOST, "acme/repo", 78, "Mine", "OPEN", "")
        .expect("attach");
    for id in ["s1", "s2"] {
        let _ = engine.record_managed_worktree_status(
            id,
            crate::git::FolderRepoStatus::Missing,
            std::time::Instant::now(),
        );
    }
    engine.update_pr_sync_sessions();

    let plan = engine.pr_sync_sessions.lock().unwrap().clone();
    let gone = plan
        .iter()
        .find(|entry| entry.session_id == "s1")
        .expect("its pull request still refreshes");
    assert!(
        gone.discovery.is_none(),
        "no branch is read in a folder that is gone"
    );
    assert_eq!(gone.known.len(), 1);
    assert!(
        plan.iter().all(|entry| entry.session_id != "s2"),
        "nothing to refresh, nothing enrolled"
    );
}
