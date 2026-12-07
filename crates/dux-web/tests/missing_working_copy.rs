//! An agent that deletes its own working copy, end to end.
//!
//! The case is real: a coding CLI merges its branch, removes the worktree it is
//! running inside, and the directory dux polls is gone. What the server must not
//! do is keep reporting that as a git error once per cycle; what it must do is
//! answer with the working copy's own verdict, and offer the way back.

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::changes::{PollTimings, with_poll_timings};
use dux_web::engine_actor::spawn_engine_thread_with_tick;
use dux_web::server::{RouterParams, build_app};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use engine_tick::TEST_ENGINE_TICK;
const TEST_POLL_TIMINGS: PollTimings = PollTimings {
    active: Duration::from_millis(40),
    idle: Duration::from_millis(200),
    existence: Duration::from_millis(40),
};
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

fn run_git(cwd: &Path, args: &[&str]) {
    let out = dux_core::test_git::fixture_git()
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn sample_session(id: &str, worktree: &str, branch: &str) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: None,
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: branch.to_string(),
            initial_branch: branch.to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string(),
        }),
    }
}

/// A server with one managed agent in a REAL worktree of a real project
/// repository, so the recreate has a repository to check the branch out from.
async fn boot() -> (
    SocketAddr,
    dux_core::test_scratch::ScratchDir,
    std::path::PathBuf,
) {
    let (addr, tmp, worktree, _repo) = boot_with_repo().await;
    (addr, tmp, worktree)
}

/// The same server, with the project repository's path handed back too, for the
/// tests that need to look at what git holds.
async fn boot_with_repo() -> (
    SocketAddr,
    dux_core::test_scratch::ScratchDir,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    boot_with_timings(TEST_POLL_TIMINGS).await
}

/// [`boot_with_repo`] with the changes watcher's cadences chosen by the test.
async fn boot_with_timings(
    timings: PollTimings,
) -> (
    SocketAddr,
    dux_core::test_scratch::ScratchDir,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();

    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create the test directory");
    run_git(&repo, &["init", "-q", "-b", "main", "."]);
    run_git(&repo, &["config", "user.email", "t@example.com"]);
    run_git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("seed.txt"), "seed\n").expect("write the test file");
    run_git(&repo, &["add", "seed.txt"]);
    run_git(&repo, &["commit", "-qm", "init"]);

    let worktree = root.join("worktrees").join("repo").join("feat");
    std::fs::create_dir_all(worktree.parent().expect("the worktree path has a parent"))
        .expect("create the test directory");
    dux_core::git::add_worktree_new_branch_at(&repo, &worktree, "feat", Some("main"))
        .expect("the agent's working copy");

    let paths = paths_in(&root);
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .create_session(&sample_session(
                "s1",
                worktree.to_string_lossy().as_ref(),
                "feat",
            ))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = with_poll_timings(timings, || {
        build_app(handle, axum::Router::new(), RouterParams::plain_http())
    });
    let addr = serve_on_loopback(app).await;
    (addr, tmp, worktree, repo)
}

/// What the agent's directory is expected to hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkingCopy {
    /// Nothing: the directory is gone.
    Missing,
    /// The working copy.
    Present,
}

/// Poll until the server has noticed what is at the agent's directory.
///
/// The tests without a browser subscription still rely on the cold `/changes`
/// read to trigger a probe; the one with a subscription lets the short
/// existence-check timer detect the change on its own.
async fn wait_for_missing(addr: SocketAddr, copy: WorkingCopy) -> serde_json::Value {
    let missing = copy == WorkingCopy::Missing;
    let client = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let _ = client
            .get(format!("http://{addr}/api/v1/sessions/s1/changes"))
            .send()
            .await;
        let body: serde_json::Value = client
            .get(format!("http://{addr}/api/v1/sessions"))
            .send()
            .await
            .expect("send the request")
            .json()
            .await
            .expect("the response body is JSON");
        let workspace = body[0]["workspace"].clone();
        if workspace["worktree_missing"] == serde_json::Value::Bool(missing) {
            return workspace;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never reported worktree_missing = {missing}");
}

/// The whole point: a directory that is gone answers with its own verdict, in a
/// sentence that names the path and never says the repository is busy, and the
/// changed-files read stays a success with nothing in it rather than a 409 per
/// poll cycle.
#[tokio::test]
async fn a_deleted_working_copy_answers_with_its_own_verdict() {
    let (addr, _tmp, worktree) = boot().await;
    let client = reqwest::Client::new();

    // A browser looking at this agent, which is what makes the poller ask about
    // it every cycle. Read, not merely opened: what the browser is told is half
    // the point, and a socket nobody drains proves nothing about what travels
    // on it.
    let (events, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .unwrap();
    let (mut sink, stream) = events.split();
    sink.send(Message::Text(
        r#"{"subscribe":["session:s1:changes","sessions"]}"#.into(),
    ))
    .await
    .unwrap();
    let frames = collect_frames(stream);

    // Precondition: while the directory is there, everything is ordinary.
    let resp = client
        .get(format!("http://{addr}/api/v1/sessions/s1/changes"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // The agent removes its own working copy from inside it.
    std::fs::remove_dir_all(&worktree).unwrap();

    let workspace = wait_for_missing(addr, WorkingCopy::Missing).await;
    let reason = workspace["quiet_reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains(worktree.to_string_lossy().as_ref()),
        "the sentence names the path: {reason}"
    );
    assert!(
        !reason.to_lowercase().contains("busy"),
        "and never calls a directory that is gone a busy repository: {reason}"
    );
    assert!(
        reason.contains("recreated"),
        "and says what it takes to get the agent running again: {reason}"
    );

    // The read settles into a success with nothing in it: the panel is quiet and
    // the sentence above is what explains it. The ONE cycle that ran before dux
    // had looked is a real error and reports as one; what this pins is that it
    // does not repeat, which is the whole bug.
    let mut settled = false;
    let settle_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < settle_deadline {
        let resp = client
            .get(format!("http://{addr}/api/v1/sessions/s1/changes"))
            .send()
            .await
            .unwrap();
        if resp.status() == 200 {
            let body: serde_json::Value = resp.json().await.unwrap();
            assert_eq!(body["staged"], serde_json::json!([]));
            assert_eq!(body["unstaged"], serde_json::json!([]));
            settled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        settled,
        "a directory that is gone must stop being reported as a git error"
    );
    for _ in 0..5 {
        let resp = client
            .get(format!("http://{addr}/api/v1/sessions/s1/changes"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "and must stay settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Several more poll cycles with nobody touching anything: whatever the
    // browser is told about this agent has to stop too.
    tokio::time::sleep(TEST_POLL_TIMINGS.idle * 3).await;
    let seen = frames.lock().unwrap().clone();

    let statuses: Vec<&serde_json::Value> = seen
        .iter()
        .filter(|f| f["event"] == "status" && f["tone"] != "busy")
        .collect();
    assert!(
        statuses.len() <= 1,
        "a directory that is gone is one transition, not one message per poll \
         cycle; got {statuses:#?}"
    );
    for status in &statuses {
        let message = status["message"].as_str().unwrap_or_default();
        assert!(
            !message.to_lowercase().contains("busy"),
            "and never calls it a busy repository: {message}"
        );
    }

    // And the row marker travels: the browser learns the working copy is gone
    // from the pushed workspace, not only by asking for it.
    let marked = seen.iter().any(|f| {
        f["event"] == "workspace"
            && f["workspace"]["sessions"]
                .as_array()
                .is_some_and(|sessions| {
                    sessions
                        .iter()
                        .any(|s| s["id"] == "s1" && s["workspace"]["worktree_missing"] == true)
                })
    });
    assert!(
        marked,
        "the row marker must reach an open browser on the wire; frames: {seen:#?}"
    );
}

/// Drain an events socket into a shared list, so a test can look at everything
/// the server said rather than waiting for one frame it expects.
fn collect_frames<S>(mut stream: S) -> std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin
        + Send
        + 'static,
{
    let frames = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&frames);
    tokio::spawn(async move {
        while let Some(Ok(frame)) = stream.next().await {
            let Ok(text) = frame.into_text() else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                sink.lock()
                    .expect("the frames lock is not poisoned")
                    .push(value);
            }
        }
    });
    frames
}

/// The way out: the branch is still in the repository, so the working copy comes
/// back at the SAME path, which is what lets the CLI find its conversation.
#[tokio::test]
async fn recreating_the_working_copy_puts_it_back_at_the_same_path() {
    let (addr, _tmp, worktree) = boot().await;
    let client = reqwest::Client::new();
    std::fs::remove_dir_all(&worktree).unwrap();
    wait_for_missing(addr, WorkingCopy::Missing).await;

    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/recreate-working-copy"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        202,
        "the checkout runs on under the recreate's record"
    );

    let recreate_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < recreate_deadline {
        if worktree.join("seed.txt").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        worktree.join("seed.txt").exists(),
        "the working copy is back at {}",
        worktree.display()
    );
    wait_for_missing(addr, WorkingCopy::Present).await;
}

/// Followed as an operation, the recreate answers a record that ends with the
/// checkout's own outcome, so a client learns the copy is back rather than only
/// that it was asked for.
#[tokio::test]
async fn a_followed_recreate_ends_with_the_checkouts_own_outcome() {
    let (addr, _tmp, worktree) = boot().await;
    std::fs::remove_dir_all(&worktree).unwrap();
    wait_for_missing(addr, WorkingCopy::Missing).await;

    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/recreate-working-copy?operation=1"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 202, "the recreate is followed");
    let record: serde_json::Value = resp.json().await.expect("the record is JSON");
    assert_eq!(record["kind"], "agent.recreate", "{record}");
    let id = record["id"].as_str().expect("the record has an id");
    let ended: serde_json::Value = reqwest::get(format!(
        "http://{addr}/api/v1/operations/{id}?wait_seconds=20"
    ))
    .await
    .expect("read the record")
    .json()
    .await
    .expect("the record is JSON");
    assert_eq!(ended["state"], "succeeded", "{ended}");
    assert!(
        ended["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Recreated the working copy for agent \"feat\"")),
        "{ended}"
    );
    assert!(worktree.join("seed.txt").exists(), "the copy is back");
}

/// Asked whether the working copy is there, dux looks at the folder now rather
/// than answering what it last saw, and keeps what it found: right after the
/// folder is deleted, with nobody showing the agent, the answer is that it is
/// gone and the agent is listed as one to recreate.
#[tokio::test]
async fn asked_about_the_working_copy_dux_looks_at_the_folder_now() {
    let (addr, _tmp, worktree) = boot().await;
    let client = reqwest::Client::new();
    let look = |id: &'static str| {
        let client = client.clone();
        async move {
            let resp = client
                .get(format!("http://{addr}/api/v1/sessions/{id}/working-copy"))
                .send()
                .await
                .expect("send the request");
            let status = resp.status().as_u16();
            (status, resp.text().await.unwrap_or_default())
        }
    };

    assert_eq!(look("s1").await, (200, r#"{"missing":false}"#.to_string()));
    std::fs::remove_dir_all(&worktree).unwrap();
    assert_eq!(look("s1").await, (200, r#"{"missing":true}"#.to_string()));
    let listed: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .expect("send the request")
        .json()
        .await
        .expect("the response body is JSON");
    let workspace = &listed[0]["workspace"];
    assert_eq!(workspace["worktree_missing"], true, "{workspace}");
    assert!(workspace["recreate"].is_object(), "{workspace}");
    assert_eq!(look("nope").await.0, 404);
}

/// An id with nothing to recreate is refused in a sentence rather than acted on:
/// the same act is a menu item, a palette command and this route.
#[tokio::test]
async fn recreating_a_working_copy_that_is_there_is_refused() {
    let (addr, _tmp, _worktree) = boot().await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/recreate-working-copy"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "refused", "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("only recreates a working copy it manages")),
        "{body}"
    );

    // An id nobody has is a 404, not a sentence about an agent that is not
    // there.
    let unknown = client
        .post(format!(
            "http://{addr}/api/v1/sessions/nope/recreate-working-copy"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
}

/// The editor is another door onto the same directory: it refuses with the
/// working copy's own sentence rather than answering with whatever the
/// filesystem said, which names no path and offers no way back.
#[tokio::test]
async fn the_editor_refuses_a_directory_that_is_gone_in_the_same_sentence() {
    let (addr, _tmp, worktree) = boot().await;
    let client = reqwest::Client::new();

    // Precondition: the tree is browsable while the directory is there.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/list"))
        .json(&serde_json::json!({ "path": "" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    std::fs::remove_dir_all(&worktree).unwrap();
    wait_for_missing(addr, WorkingCopy::Missing).await;

    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/list"))
        .json(&serde_json::json!({ "path": "" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(
        resp.headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("refused")
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    let msg = body["message"].as_str().unwrap();
    assert!(
        msg.contains(worktree.to_string_lossy().as_ref()),
        "the refusal names the path: {body}"
    );
    assert!(msg.contains("recreated"), "and the way back: {body}");
    assert!(
        body["segments"]
            .as_array()
            .is_some_and(|segs| segs.iter().any(|s| s["name"].is_string())),
        "path should be a name chip: {body}"
    );

    // The write door is shut too, not only the read one.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/write"))
        .json(&serde_json::json!({ "path": "seed.txt", "content": "x" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(
        resp.headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("refused")
    );
}

/// Recreating one agent's working copy must not sever another's. Measured on
/// git 2.55: `git worktree prune` removes EVERY registration whose directory is
/// unreachable at that instant, so a sibling agent on a mount that is down lost
/// its registration permanently and `git status` in its restored directory
/// answered that it is not a git repository.
#[tokio::test]
async fn recreating_one_working_copy_leaves_an_unreachable_sibling_alone() {
    let (addr, _tmp, worktree, repo) = boot_with_repo().await;
    let client = reqwest::Client::new();

    let sibling = worktree.parent().unwrap().join("other");
    dux_core::git::add_worktree_new_branch_at(&repo, &sibling, "other", Some("main"))
        .expect("a sibling agent's working copy");
    let stashed = worktree.parent().unwrap().join("other-unreachable");

    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::rename(&sibling, &stashed).expect("the sibling's mount goes away");
    wait_for_missing(addr, WorkingCopy::Missing).await;

    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/recreate-working-copy"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        202,
        "the checkout runs on under the recreate's record"
    );
    wait_for_missing(addr, WorkingCopy::Present).await;

    std::fs::rename(&stashed, &sibling).expect("the sibling's mount comes back");
    let listed = dux_core::test_git::fixture_git()
        .args(["-C", &repo.to_string_lossy(), "worktree", "list"])
        .output()
        .expect("git runs");
    let listing = String::from_utf8_lossy(&listed.stdout);
    assert!(
        listing.contains("[other]"),
        "the sibling's registration survived: {listing}"
    );
    let status = dux_core::test_git::fixture_git()
        .args(["-C", &sibling.to_string_lossy(), "status", "--porcelain=v1"])
        .output()
        .expect("git runs");
    assert!(
        status.status.success(),
        "and its directory still works: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// The look finds the folder gone before the watcher's poll does, so the watcher
/// later finds nothing new to say: the look must empty the browser's file list.
#[tokio::test]
async fn a_look_that_finds_the_folder_gone_empties_a_browsers_changes_pane() {
    let slow = Duration::from_secs(600);
    let (addr, _tmp, worktree, _repo) = boot_with_timings(PollTimings {
        active: slow,
        idle: slow,
        existence: slow,
    })
    .await;
    let client = reqwest::Client::new();
    let (events, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .unwrap();
    let (mut sink, stream) = events.split();
    sink.send(Message::Text(
        r#"{"subscribe":["session:s1:changes"]}"#.into(),
    ))
    .await
    .unwrap();
    let frames = collect_frames(stream);

    std::fs::write(worktree.join("new.txt"), "x\n").unwrap();
    let changes_url = format!("http://{addr}/api/v1/sessions/s1/changes");
    let body: serde_json::Value = client
        .get(&changes_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["unstaged"].as_array().map(Vec::len), Some(1), "{body}");
    let before = frames.lock().unwrap().len();

    std::fs::remove_dir_all(&worktree).unwrap();
    let look = client
        .get(format!("http://{addr}/api/v1/sessions/s1/working-copy"))
        .send()
        .await
        .unwrap();
    assert_eq!(look.text().await.unwrap(), r#"{"missing":true}"#);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let told = frames.lock().unwrap()[before..]
            .iter()
            .any(|f| f["event"] == "session.changes");
        if told {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the browser was never told the file list changed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let body: serde_json::Value = client
        .get(&changes_url)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["unstaged"], serde_json::json!([]), "{body}");
}
