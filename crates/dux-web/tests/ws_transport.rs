//! End-to-end WebSocket transport tests (the "debug client").
//!
//! Reads and actions are REST (`/api/v1/...`); change/status signals ride
//! `/ws/events`; terminal byte streams ride the nested per-PTY sockets.

use std::net::SocketAddr;
use std::time::Duration;

use dux_core::config::{ProjectConfig, ProviderCommandConfig};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::spawn_test_engine;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

fn sample_session(
    id: &str,
    project_id: &str,
    branch: &str,
    worktree: &str,
) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: Some(format!("{id}-title")),
        started_providers: Vec::new(),
        desired_running: true,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: project_id.to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: branch.to_string(),
            initial_branch: branch.to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string(),
        }),
    }
}

async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with_extra_sessions(&[]).await
}

/// [`boot`], with one more session per id in `extra`, each on a branch named
/// after it and in a plain directory of its own under the root.
async fn boot_with_extra_sessions(
    extra: &[&str],
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        // Seed the owning project so session-delete (which looks up the project)
        // can take the inline path.
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1-name".to_string()),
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
                "p1",
                "feat",
                root.to_string_lossy().as_ref(),
            ))
            .expect("save the test agent");
        for id in extra {
            let worktree = root.join(id);
            std::fs::create_dir_all(&worktree).expect("create the test directory");
            store
                .create_session(&sample_session(
                    id,
                    "p1",
                    id,
                    worktree.to_string_lossy().as_ref(),
                ))
                .expect("save the test agent");
        }
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    // The sample session's provider is "claude", which isn't on PATH in CI. Override
    // it with `cat`, a runnable program that echoes stdin so the real launch flow
    // spawns a streaming PTY (the marker the streaming tests send is echoed back).
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    // Companion terminals run `config.terminal.command`; override it with `cat` so a
    // created terminal echoes input back the same way the provider override does.
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

/// Like `boot()`, but the session's worktree is a REAL git repo: `f.txt` is
/// committed with three lines, then its working copy is modified WITHOUT a
/// commit so a working-tree-vs-HEAD diff exists.
async fn boot_with_repo() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();

    // Build the git repo at the worktree root.
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&root)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(root.join("f.txt"), "line1\nline2\nline3\n").expect("write file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
    // Modify the working copy without committing so HEAD != working tree.
    std::fs::write(root.join("f.txt"), "line1\nCHANGED\nline3\n").expect("overwrite");

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1-name".to_string()),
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
                "p1",
                "feat",
                root.to_string_lossy().as_ref(),
            ))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

/// HTTP `POST /api/v1/sessions/:id/files/diff` returns both raw sides of a changed
/// file and rejects a path that escapes the worktree, the HTTP-layer coverage that
/// replaced the deleted WS `get_diff` test (route wiring, session resolution, the
/// boundary, and JSON shape).
#[tokio::test]
async fn http_file_diff_returns_sides_and_rejects_traversal() {
    let (addr, _tmp) = boot_with_repo().await;
    let client = reqwest::Client::new();

    // The seeded repo has f.txt = "line2" at HEAD, "CHANGED" in the working copy.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/diff"))
        .json(&serde_json::json!({ "path": "f.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["binary"], false, "{body}");
    assert!(
        body["original"].as_str().unwrap().contains("line2"),
        "original (HEAD) side missing committed content: {body}"
    );
    assert!(
        body["modified"].as_str().unwrap().contains("CHANGED"),
        "modified (working) side missing the edit: {body}"
    );
    // Pin which side each string lands on: catch an original/modified swap.
    assert!(
        !body["original"].as_str().unwrap().contains("CHANGED"),
        "original (HEAD) side must not carry the working edit: {body}"
    );
    assert!(
        !body["modified"].as_str().unwrap().contains("line2"),
        "modified (working) side must not carry the replaced HEAD line: {body}"
    );

    // A path escaping the worktree is rejected at the boundary → 400.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/diff"))
        .json(&serde_json::json!({ "path": "../escape" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400, "path traversal must be rejected");
}

/// `count` lines reading `<word> 0` up to `<word> <count - 1>`, each ending in a newline.
fn numbered_lines(word: &str, count: usize) -> String {
    use std::fmt::Write as _;
    (0..count).fold(String::new(), |mut lines, i| {
        writeln!(lines, "{word} {i}").expect("writing to a String cannot fail");
        lines
    })
}

/// A version past the editor's size ceiling answers 200 with the head of git's
/// own patch rather than the 400 it used to, so the browser has something to
/// show for a file it cannot hold.
#[tokio::test]
async fn http_file_diff_answers_a_huge_file_with_the_diff_head() {
    let (addr, tmp) = boot_with_repo().await;
    // Comfortably past the 5 MiB working-copy ceiling, in lines short enough
    // that the patch is far longer than the head cap.
    let huge = numbered_lines("line", 600_000);
    assert!(
        huge.len() > 5 * 1024 * 1024,
        "the fixture must be past the ceiling"
    );
    std::fs::write(tmp.path().join("big.txt"), &huge).expect("write big file");

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/diff"))
        .json(&serde_json::json!({ "path": "big.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "a huge file is answered, not refused");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["path"], "big.txt", "{body:#}");
    assert!(
        body.get("original").is_none() && body.get("modified").is_none(),
        "the head answer carries no sides: {body:#}"
    );
    let head = &body["head"];
    assert_eq!(head["truncated"], true, "{body:#}");
    assert_eq!(head["binary"], false, "{body:#}");
    assert_eq!(head["shown_lines"], 4_000, "{body:#}");
    assert!(
        head["total_lines"].as_u64().unwrap() > 4_000,
        "the total must count past what was kept: {body:#}"
    );
    assert!(
        head["text"].as_str().unwrap().contains("+line 0"),
        "the head holds the start of the patch: {body:#}"
    );
}

/// The same answer for a file that is COMMITTED and then rewritten, which takes
/// git's `HEAD --` branch rather than the untracked `--no-index` one. The two
/// branches differ in their arguments and in which exit codes count as success,
/// so covering only one of them covers half the feature.
#[tokio::test]
async fn http_file_diff_answers_a_huge_tracked_file_with_the_diff_head() {
    let (addr, tmp) = boot_with_repo().await;
    let root = tmp.path().to_path_buf();
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&root)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    // Committed over the ceiling, then rewritten line for line so the patch is
    // far longer than the head cap.
    let committed = numbered_lines("old", 600_000);
    assert!(committed.len() > 5 * 1024 * 1024);
    std::fs::write(root.join("tracked-big.txt"), &committed).expect("write");
    run(&["add", "--", "tracked-big.txt"]);
    run(&["commit", "-q", "-m", "big"]);
    let rewritten = numbered_lines("new", 600_000);
    std::fs::write(root.join("tracked-big.txt"), &rewritten).expect("rewrite");

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/files/diff"))
        .json(&serde_json::json!({ "path": "tracked-big.txt" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "a huge tracked file is answered too");
    let body: serde_json::Value = resp.json().await.unwrap();
    let head = &body["head"];
    assert_eq!(head["truncated"], true, "{body:#}");
    assert_eq!(head["binary"], false, "{body:#}");
    assert_eq!(head["shown_lines"], 4_000, "{body:#}");
    assert!(
        head["text"].as_str().unwrap().starts_with("diff --git "),
        "the HEAD branch's patch starts with git's own header: {body:#}"
    );
}

/// HTTP `GET /api/v1/sessions/:id/files/raw` (the markdown-preview image proxy)
/// serves a worktree file's bytes with a guessed content type, and rejects a path
/// that escapes the worktree.
#[tokio::test]
async fn http_file_raw_serves_bytes_and_rejects_traversal() {
    let (addr, _tmp) = boot_with_repo().await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!(
            "http://{addr}/api/v1/sessions/s1/files/raw?path=f.txt"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    // No image extension → generic content type; body is the working copy on disk.
    assert_eq!(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    // Hardening headers must be present so a direct navigation to a worktree .svg
    // can't run script in dux's origin (same-origin stored XSS).
    let header = |name: reqwest::header::HeaderName| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(header(reqwest::header::CONTENT_SECURITY_POLICY), "sandbox");
    assert_eq!(header(reqwest::header::X_CONTENT_TYPE_OPTIONS), "nosniff");
    assert!(
        header(reqwest::header::CONTENT_DISPOSITION).contains("attachment"),
        "raw responses must be Content-Disposition: attachment"
    );
    assert_eq!(resp.text().await.unwrap(), "line1\nCHANGED\nline3\n");

    let resp = client
        .get(format!(
            "http://{addr}/api/v1/sessions/s1/files/raw?path=../escape"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400, "path traversal must be rejected");
}

/// Like `boot()`, but project `p1`'s path is a REAL git repo (init + commit) so
/// `git worktree add` succeeds, and no session is seeded (the test creates one).
/// `pull_before_creating_agent_by_default` is disabled because the test repo has
/// no remote, so a pre-create pull would fail.
async fn boot_for_create_agent() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_for_create_agent_with(|_, _| {}).await
}

/// The same fixture with one last chance to touch the engine before the
/// actor thread owns it.
async fn boot_for_create_agent_with(
    prepare: impl FnOnce(&mut dux_core::engine::Engine, &std::path::Path),
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();

    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&root)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(root.join("f.txt"), "line1\n").expect("write file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1-name".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    // The spawned agent provider defaults to "claude"; override with `cat` so the
    // launch flow spawns a runnable PTY in CI.
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    // The test repo has no remote, so a pre-create pull would fail; disable it.
    engine.config.defaults.pull_before_creating_agent_by_default = false;
    prepare(&mut engine, tmp.path());
    let handle = spawn_test_engine(engine, &tmp);
    let addr = serve_on_loopback(router(handle)).await;
    (addr, tmp)
}

/// Poll `GET /api/v1/workspace` until `pred` holds or the deadline lapses. The
/// document is also pushed over `/ws/events`, but polling the REST read is the
/// simpler synchronization here: these tests care that the server's state
/// settled, not how a client learns it (the push has its own tests in
/// `tests/workspace_push.rs`). `true` if `pred` ever held.
async fn wait_for_workspace<F>(addr: SocketAddr, pred: F) -> bool
where
    F: Fn(&serde_json::Value) -> bool,
{
    let client = reqwest::Client::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(resp) = client
            .get(format!("http://{addr}/api/v1/workspace"))
            .send()
            .await
            && let Ok(v) = resp.json::<serde_json::Value>().await
            && pred(&v)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    false
}

/// Whether the spine's ONE flat `terminals` collection carries `terminal_id`
/// tagged as owned by a session. Terminals arrive flat rather than nested
/// inside the session or project that owns them, each carrying a tagged owner,
/// so this and its sibling below read the tag instead of the nesting.
fn spine_has_terminal(spine: &serde_json::Value, terminal_id: &str) -> bool {
    spine_terminal_has_owner_kind(spine, terminal_id, "session")
}

/// Whether the spine's flat `terminals` collection carries `terminal_id` tagged
/// as owned by a project.
fn spine_has_project_terminal(spine: &serde_json::Value, terminal_id: &str) -> bool {
    spine_terminal_has_owner_kind(spine, terminal_id, "project")
}

fn spine_terminal_has_owner_kind(spine: &serde_json::Value, terminal_id: &str, kind: &str) -> bool {
    spine["terminals"].as_array().is_some_and(|terminals| {
        terminals.iter().any(|t| {
            t["id"].as_str() == Some(terminal_id) && t["owner"]["kind"].as_str() == Some(kind)
        })
    })
}

/// Concrete type for a connected test WebSocket.
type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connect a `/ws/events` client and read its server-assigned connection id from
/// the first `connected` frame (used as the `X-Connection-Id` header so a REST
/// action's status toasts scope back to it).
async fn connect_events(addr: SocketAddr) -> (ClientWs, String) {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .expect("open the websocket");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(500), ws.next()).await
            && let Ok(t) = m.into_text()
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            && v["event"] == "connected"
        {
            return (
                ws,
                v["id"]
                    .as_str()
                    .expect("the hello frame carries a connection id")
                    .to_string(),
            );
        }
    }
    panic!("never received the connected frame");
}

/// [`connect_events`] presenting `user_agent`, as a browser's events socket
/// presents the same one its terminal sockets do.
async fn connect_events_as(addr: SocketAddr, user_agent: &str) -> (ClientWs, String) {
    connect_events_at(addr, "/ws/events", user_agent).await
}

/// Whether a `status` event whose message contains `needle` arrives within the
/// window (`/ws/events` status shape `{"event":"status",...,"message":...}`).
async fn saw_status(ws: &mut ClientWs, needle: &str, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"status\"")
            && t.contains(needle)
        {
            return true;
        }
    }
    false
}

/// Whether one `status` frame carrying EVERY one of `needles` arrives within the
/// window. Separate from [`saw_status`] because the deferred-create tests must
/// pin the key and the tone to the SAME frame: a create emits a busy and a final
/// under one key, and matching them across two frames would let a test pass on
/// the busy alone.
async fn saw_status_with(ws: &mut ClientWs, needles: &[&str], timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"status\"")
            && needles.iter().all(|needle| t.contains(needle))
        {
            return true;
        }
    }
    false
}

/// The first `status` frame carrying every one of `needles`, parsed, if one
/// arrives within the window: [`saw_status_with`] for a test that compares
/// what the frame says.
async fn status_frame_with(
    ws: &mut ClientWs,
    needles: &[&str],
    timeout: Duration,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"status\"")
            && needles.iter().all(|needle| t.contains(needle))
        {
            return serde_json::from_str(&t).ok();
        }
    }
    None
}

/// Assert a change followed as an operation answered `202` with a `Location`
/// naming its record, and hand back the record's id.
async fn followed(resp: reqwest::Response) -> String {
    assert_eq!(resp.status().as_u16(), 202, "a followed change answers 202");
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("a Location header")
        .to_string();
    let record: serde_json::Value = resp.json().await.expect("the record");
    let id = record["id"].as_str().expect("the record's id").to_string();
    assert_eq!(location, format!("/api/v1/operations/{id}"));
    id
}

/// Follow a create's `202` record until it succeeds, and read the agent it
/// names as `GET /api/v1/sessions/{id}` serves it.
async fn created_session(addr: SocketAddr, resp: reqwest::Response) -> serde_json::Value {
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["state"], "succeeded", "{record}");
    let id = record["created"][0].as_str().expect("the created agent");
    reqwest::Client::new()
        .get(format!("http://{addr}/api/v1/sessions/{id}"))
        .send()
        .await
        .expect("GET session")
        .json()
        .await
        .expect("session json")
}

/// Read operation `id` in short waits until it has an outcome, the way a client
/// that asked for it does.
async fn operation_outcome(addr: SocketAddr, id: &str) -> serde_json::Value {
    let client = reqwest::Client::new();
    for _ in 0..15 {
        let record: serde_json::Value = client
            .get(format!(
                "http://{addr}/api/v1/operations/{id}?wait_seconds=2"
            ))
            .send()
            .await
            .expect("GET operation")
            .json()
            .await
            .expect("the record");
        if record["state"] != "running" {
            return record;
        }
    }
    panic!("operation {id} never finished");
}

/// Whether a `status` event of the given tone arrives within the window,
/// regardless of its wording. Used by the replay test, which cares that an
/// outcome of that tone reached (or did not reach) a connection, not about the
/// exact sentence a git failure produced.
async fn saw_status_tone(ws: &mut ClientWs, tone: &str, timeout: Duration) -> Option<String> {
    let needle = format!("\"tone\":\"{tone}\"");
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"status\"")
            && t.contains(&needle)
        {
            return Some(t.to_string());
        }
    }
    None
}

/// Boot with `p1` carrying a startup command that BLOCKS on a FIFO the caller
/// controls, so a keyed `Busy` stays provably up for exactly as long as the test
/// wants: no sleep, no polling for a race, just a process parked on
/// a read that nothing but the test can satisfy.
///
/// Returns the FIFO path; writing anything to it lets the command exit and the
/// keyed final arrive.
async fn boot_with_gated_startup_command() -> (
    SocketAddr,
    std::path::PathBuf,
    dux_core::test_scratch::ScratchDir,
) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let gate = root.join("startup-gate");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate)
        .status()
        .expect("spawn mkfifo");
    assert!(made.success(), "mkfifo {} failed", gate.display());
    // The agent works in the project's checkout, which git must confirm is a
    // repository before dux runs the startup command in it.
    let init = dux_core::test_git::fixture_git()
        .args(["init", "-q"])
        .arg(&root)
        .status()
        .expect("spawn git init");
    assert!(init.success(), "git init {} failed", root.display());

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1-name".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                // Blocks until the test opens the FIFO for writing.
                startup_command: Some(format!("cat {}", gate.display())),
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .create_session(&sample_session(
                "s1",
                "p1",
                "feat",
                root.to_string_lossy().as_ref(),
            ))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    // Pin the shell so the gate command is interpreted identically everywhere,
    // rather than depending on whatever login shell the host defaults to.
    engine.config.startup_command_terminal.command = "sh".to_string();
    engine.config.startup_command_terminal.args = vec!["-c".to_string()];
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, gate, tmp)
}

/// Release the gated startup command by opening its FIFO for writing.
///
/// Opening a FIFO for write blocks until a reader is present, and a blocked
/// thread would keep the test's runtime from ever shutting down, so a reader
/// that never arrives would look like a hang rather than a failure. The FIFO is
/// opened without blocking, again and again until a reader is there, and the
/// bound turns a reader that never comes into a named failure.
async fn release_gate(gate: std::path::PathBuf) {
    use std::os::unix::fs::OpenOptionsExt;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
            .open(&gate);
        match opened {
            Ok(mut writer) => {
                std::io::Write::write_all(&mut writer, b"go\n").expect("write the gate");
                return;
            }
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "nothing ever opened {} for reading, so the gate could not be released",
                    gate.display()
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("open {} for writing: {error}", gate.display()),
        }
    }
}

/// The connect-time snapshot replay, in both directions, over a real socket.
///
/// This glue had NO coverage: replacing the replay loop in `ws_events` with a
/// discarded call broke nothing in the whole suite, even though it is the only
/// thing that tells a client about work it did not personally start. The
/// retention split makes it MORE load-bearing, since an in-flight `Busy` is now
/// the main thing the snapshot exists to carry.
///
/// Both statuses are raised WITHOUT an `X-Connection-Id`, so their scope is
/// `All` and per-connection filtering cannot make this pass for the wrong
/// reason.
#[tokio::test]
async fn a_new_connection_is_told_about_work_in_flight_and_about_the_outcome_it_missed() {
    let (addr, gate, _tmp) = boot_with_gated_startup_command().await;

    // The browser that is already open when the operation starts.
    let (mut ws_a, _id_a) = connect_events(addr).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/rerun-startup-command"
        ))
        .send()
        .await
        .expect("POST rerun-startup-command");
    assert_eq!(
        resp.status().as_u16(),
        202,
        "the command is accepted, with the record of the run still going"
    );

    // The operation is now parked on the FIFO, so the busy is provably still in
    // flight for the rest of this block.
    assert!(
        saw_status_tone(&mut ws_a, "busy", Duration::from_secs(10))
            .await
            .is_some(),
        "the attached connection must see the busy live"
    );

    // DIRECTION ONE: a browser that opens mid-operation is handed the spinner
    // out of the connect-time snapshot, having seen no live broadcast at all.
    let (mut ws_b, _id_b) = connect_events(addr).await;
    let replayed_busy = saw_status_tone(&mut ws_b, "busy", Duration::from_secs(5)).await;
    assert!(
        replayed_busy.is_some(),
        "a connection opened mid-operation must be replayed the in-flight busy"
    );

    // Let the startup command finish; its keyed final replaces the busy.
    release_gate(gate).await;
    assert!(
        saw_status_tone(&mut ws_a, "info", Duration::from_secs(15))
            .await
            .is_some(),
        "the attached connection must see the final live"
    );

    // DIRECTION TWO: the dropped-socket journey. A connection made after the
    // operation ended is still inside `FINAL_REPLAY_WINDOW`, so it is handed the
    // outcome rather than an empty snapshot. Without this a tab whose socket
    // blipped across the operation would sit on a spinner forever and never
    // learn what happened.
    let (mut ws_c, _id_c) = connect_events(addr).await;
    let replayed_final = saw_status_tone(&mut ws_c, "info", Duration::from_secs(5)).await;
    assert!(
        replayed_final.is_some(),
        "a connection made just after the operation must be replayed its outcome"
    );
    // …and the spinner must NOT come back with it: the final retired it.
    assert!(
        saw_status_tone(&mut ws_c, "busy", Duration::from_millis(800))
            .await
            .is_none(),
        "a finished operation must not be replayed as still running"
    );
}

/// A final stays continuously replayable from the moment it is broadcast: two
/// fresh connections, one straight after the final and one a second and a half
/// later, must BOTH be handed it.
///
/// This exists because a container run reported a snapshot that was empty ~1s
/// after a final and populated ~2.5s after it, which is non-monotonic and so
/// cannot be the replay window. Nothing in this tree reproduces it, and this
/// test is the guard that says so in the shape the report described: a gap of
/// any length in that first stretch fails it. It drives the real actor through
/// the real create path rather than the controller, because the reported
/// journey was an ASYNC final delivered by a worker followup, not a synchronous
/// command result.
#[tokio::test]
async fn a_final_is_replayable_continuously_from_the_moment_it_is_broadcast() {
    let (addr, tmp) = boot_for_create_agent().await;
    // A create that attaches to an existing branch is nowhere on the screen, so the
    // browser is sent its final; a plain create leaves that to the new row.
    let made = dux_core::test_git::fixture_git()
        .args(["branch", "replay"])
        .current_dir(tmp.path())
        .status()
        .expect("spawn git")
        .success();
    assert!(made, "creating the branch to attach to failed");
    let (mut ws_a, _id_a) = connect_events(addr).await;

    // No `X-Connection-Id`, so the create's statuses are `All`-scoped and every
    // connection is entitled to them.
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .json(&serde_json::json!({
            "kind": "new",
            "project_id": "p1",
            "name": "replay",
            "use_existing_branch": true,
        }))
        .send()
        .await
        .expect("POST create");
    assert!(
        resp.status().is_success(),
        "create must be accepted, got {}",
        resp.status()
    );

    // Wait for the create's INFO final on the live socket, so the rest of the
    // test is timed from the broadcast rather than from the POST.
    assert!(
        saw_status_tone(&mut ws_a, "info", Duration::from_secs(20))
            .await
            .is_some(),
        "the attached connection must see the create final"
    );

    // Straight after the final.
    let (mut ws_b, _id_b) = connect_events(addr).await;
    assert!(
        saw_status_tone(&mut ws_b, "info", Duration::from_secs(5))
            .await
            .is_some(),
        "a connection made immediately after the final must be replayed it"
    );

    // And again after the interval the report said was empty. Presence at both
    // ends brackets the reported gap: the snapshot cannot have dropped the final
    // and picked it back up in between, because a drop is permanent until a new
    // `set` on the key, and no second create runs here.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (mut ws_c, _id_c) = connect_events(addr).await;
    assert!(
        saw_status_tone(&mut ws_c, "info", Duration::from_secs(5))
            .await
            .is_some(),
        "a connection made 1.5s after the final must still be replayed it"
    );

    // Nothing may have dismissed it either: a server-driven `status_cleared` for
    // a finished operation is what the retention split removed.
    let cleared = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            if let Some(Ok(m)) = ws_a.next().await
                && let Ok(t) = m.into_text()
                && t.contains("status_cleared")
            {
                return t.to_string();
            }
        }
    })
    .await;
    assert!(
        cleared.is_err(),
        "no status_cleared may be sent for a finished create, got {cleared:?}"
    );
}

/// A failed delete is reported to the connection that was watching, and the
/// error arrives STICKY end to end, from the engine resolver to the wire.
///
/// (What happens to that error THIRTY SECONDS later, when it leaves the replay
/// window, is pinned in `dux_core::statusline` and in the emitter tests, which
/// can drive the clock. It is deliberately not tested here: a thirty-second
/// sleep in the suite would cost more than the coverage is worth.)
#[tokio::test]
async fn a_half_done_delete_reports_a_sticky_error_to_the_watching_connection() {
    let (addr, tmp) = boot_with_extra_sessions(&["s2", "s3"]).await;
    let (mut ws_a, _id_a) = connect_events(addr).await;

    // Deleting s1 with its worktree runs an async removal whose git call fails
    // (the seeded worktree path is a plain directory, not a linked worktree).
    let client = reqwest::Client::new();
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1?delete_worktree=true"
        ))
        .send()
        .await
        .expect("DELETE session");
    // The removal runs on, so the delete is accepted with its record; the
    // failure arrives as a status.
    followed(resp).await;

    let seen = saw_status_tone(&mut ws_a, "error", Duration::from_secs(10)).await;
    let seen = seen.expect("the attached connection must receive the broadcast error");

    // A failed worktree removal leaves an orphaned directory on disk that only
    // the user can clear, so this toast must wait for them rather than time out.
    assert!(
        seen.contains("\"sticky\":true"),
        "a half-done delete must be marked sticky on the wire, got {seen}"
    );

    // The same delete of s2, with its branch, followed as an operation: it
    // answers with an id at once, and the record ends on the same kind of
    // final and says what became of each part: the agent is gone, its
    // worktree could not be removed, and its branch was never reached.
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s2?delete_worktree=true&delete_branch=true&operation=1"
        ))
        .send()
        .await
        .expect("DELETE session");
    let op = followed(resp).await;
    let seen = saw_status_tone(&mut ws_a, "error", Duration::from_secs(10)).await;
    let seen = seen.expect("the second delete's error reaches the connection too");
    let record = operation_outcome(addr, &op).await;
    let frame: serde_json::Value = serde_json::from_str(&seen).unwrap();
    assert_eq!(record["state"], "partial");
    assert_eq!(record["message"], frame["message"]);
    assert_eq!(record["removed"], serde_json::json!(["s2"]));
    let parts = record["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2, "{record}");
    assert_eq!(parts[0]["part"], "worktree");
    assert_eq!(
        parts[0]["subject"],
        tmp.path().join("s2").to_string_lossy().as_ref()
    );
    assert_eq!(parts[0]["outcome"], "failed");
    assert_eq!(
        parts[1],
        serde_json::json!({"part": "branch", "subject": "s2", "outcome": "kept"})
    );

    // A browser with s3 open that has not claimed it sees only the take-over
    // card, so a delete of s3 from a client with no connection of its own
    // goes ahead without it.
    let _covered = connect_pty_as(addr, "/ws/sessions/s3/pty", "dux-test-browser").await;
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s3"))
        .send()
        .await
        .expect("DELETE session");
    assert_eq!(resp.status().as_u16(), 204);
}

/// A delete's look for a mount that finds none is withdrawn from the browser
/// as soon as it ends, rather than staying up until it times out, and the
/// delete that follows reaches the browser as one busy and one ending.
#[tokio::test]
async fn a_delete_that_finds_no_mount_withdraws_its_look_at_once() {
    let (addr, _tmp) = boot_with_extra_sessions(&["s2"]).await;
    let (mut ws, _id) = connect_events(addr).await;

    let resp = reqwest::Client::new()
        .delete(format!(
            "http://{addr}/api/v1/sessions/s2?delete_worktree=true"
        ))
        .send()
        .await
        .expect("DELETE session");
    followed(resp).await;

    let look = status_frame_with(
        &mut ws,
        &["Checking whether another filesystem is mounted"],
        Duration::from_secs(10),
    )
    .await
    .expect("the look's busy reaches the connection");
    let key = look["key"].as_str().expect("the look is keyed").to_string();

    // Every frame after the look's busy until the delete ends, and a second
    // more for a late duplicate.
    let mut frames: Vec<serde_json::Value> = Vec::new();
    let ended = |frames: &[serde_json::Value]| {
        frames.iter().any(|frame| {
            frame["event"] == "status" && frame["tone"] != "busy" && frame["key"] != key.as_str()
        })
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !ended(&frames) {
        if let Some(frame) =
            wait_for_frame_text(&mut ws, Duration::from_millis(200), |_| true).await
        {
            frames.push(frame);
        }
    }
    while let Some(frame) = wait_for_frame_text(&mut ws, Duration::from_secs(1), |_| true).await {
        frames.push(frame);
    }

    assert!(
        frames
            .iter()
            .any(|frame| frame["event"] == "status_cleared" && frame["key"] == key.as_str()),
        "the look {key} was never withdrawn from the browser: {frames:?}"
    );
    // The delete itself reaches the browser once: one busy and one ending
    // under one key of its own, and no other status.
    let delete: Vec<_> = frames
        .iter()
        .filter(|frame| frame["event"] == "status")
        .collect();
    assert_eq!(delete.len(), 2, "{delete:?}");
    assert_eq!(delete[0]["tone"], "busy", "{delete:?}");
    assert_ne!(delete[1]["tone"], "busy", "{delete:?}");
    assert!(delete[0]["key"].is_string(), "{delete:?}");
    assert_ne!(delete[0]["key"], key.as_str(), "{delete:?}");
    assert_eq!(delete[0]["key"], delete[1]["key"], "{delete:?}");
}

/// The first frame within `timeout` that `matches`, parsed.
async fn wait_for_frame_text(
    ws: &mut ClientWs,
    timeout: Duration,
    matches: impl Fn(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && let Ok(frame) = serde_json::from_str::<serde_json::Value>(&t)
            && matches(&frame)
        {
            return Some(frame);
        }
    }
    None
}

/// The server's listing entry for events connection `tab`, or null.
async fn listed_connection(addr: SocketAddr, tab: &str) -> serde_json::Value {
    let listed: serde_json::Value =
        reqwest::get(format!("http://{addr}/api/v1/server/connections"))
            .await
            .expect("GET connections")
            .json()
            .await
            .expect("a JSON listing");
    listed
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == tab))
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// Take the agent over through terminal socket `pty` of events connection
/// `tab`, and wait until the server lists `tab` as driving.
async fn take_over(addr: SocketAddr, pty: &mut ClientWs, tab: &str) {
    pty.send(Message::Text(
        r#"{"rows":24,"cols":80,"takeover":true}"#.into(),
    ))
    .await
    .expect("send the take-over");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while listed_connection(addr, tab).await["driving"] != true {
        assert!(tokio::time::Instant::now() < deadline, "{tab} never drove");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Take the agent over through terminal socket `pty` of events connection
/// `tab`, send a beat saying its page is looked at, then lose the socket
/// without closing it and wait until the server has seen it go: the page is in
/// the way of a change to the agent for the presence grace.
async fn lose_while_driving(addr: SocketAddr, mut pty: ClientWs, tab: &str) {
    take_over(addr, &mut pty, tab).await;
    pty.send(Message::Text(r#"{"beat":1,"viewed":true}"#.into()))
        .await
        .expect("send the beat");
    next_event_frame(&mut pty, "beat", Duration::from_secs(8))
        .await
        .expect("the beat is answered");
    drop(pty);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let listed = listed_connection(addr, tab).await;
        if listed["attachments"].as_array().map_or(0, Vec::len) == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{tab}'s socket is still attached: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Open a terminal socket at `path` (query included) presenting
/// `user_agent`, and wait for its handshake, by which time it is attached.
async fn connect_pty_as(addr: SocketAddr, path: &str, user_agent: &str) -> ClientWs {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("build the websocket request");
    request.headers_mut().insert(
        "user-agent",
        user_agent.parse().expect("a valid user agent header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("connect the pty socket");
    next_event_frame(&mut ws, "connected", Duration::from_secs(8))
        .await
        .expect("the pty handshake");
    ws
}

/// DELETE `/api/v1/sessions/{id}` as the browser tab `connection` (or as a
/// client with none), answering the status and the body.
async fn delete_agent_as(
    addr: SocketAddr,
    id: &str,
    connection: Option<&str>,
) -> (u16, serde_json::Value) {
    let mut request = reqwest::Client::new().delete(format!("http://{addr}/api/v1/sessions/{id}"));
    if let Some(connection) = connection {
        request = request.header("x-connection-id", connection);
    }
    let resp = request.send().await.expect("DELETE session");
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap_or(serde_json::Value::Null);
    (status, body)
}

/// Retry the delete of `id` until it is no longer refused, for up to five
/// seconds, answering the last status: a socket's close reaches the server a
/// moment after the client sends it.
async fn delete_agent_once_free(addr: SocketAddr, id: &str, connection: Option<&str>) -> u16 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (status, _) = delete_agent_as(addr, id, connection).await;
        if status != 409 || tokio::time::Instant::now() >= deadline {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The server's connections list names each browser tab with its address and
/// what it streams. A browser tab's terminal sockets name its events
/// connection, so a tab deleting the agent is not in its own way; a second tab
/// on the same machine, with the same address and the same `User-Agent`, that
/// drove the agent and lost its socket while looking at it is, listed once,
/// while the row is free, and is not once the asking tab has taken it over.
#[tokio::test]
async fn a_lost_second_tab_on_the_same_machine_is_in_the_way_until_the_asking_tab_takes_over() {
    let (addr, _tmp) = boot().await;
    let (_events_a, tab_a) = connect_events_as(addr, "dux-same-browser").await;
    let (_events_b, tab_b) = connect_events_as(addr, "dux-same-browser").await;
    let page_a = "0123456789abcdef0123456789abcdef";
    let mut pty_a = connect_pty_as(
        addr,
        &format!("/ws/sessions/s1/pty?events={tab_a}&page={page_a}"),
        "dux-same-browser",
    )
    .await;
    let pty_b = connect_pty_as(
        addr,
        &format!("/ws/sessions/s1/pty?events={tab_b}"),
        "dux-same-browser",
    )
    .await;

    let listed: serde_json::Value =
        reqwest::get(format!("http://{addr}/api/v1/server/connections"))
            .await
            .expect("GET connections")
            .json()
            .await
            .unwrap();
    let listed = listed.as_array().expect("an array");
    assert_eq!(listed.len(), 2, "{listed:?}");
    for tab in [&tab_a, &tab_b] {
        let entry = listed
            .iter()
            .find(|entry| entry["id"] == tab.as_str())
            .unwrap_or_else(|| panic!("{tab} is listed: {listed:?}"));
        assert_eq!(entry["surface"], "browser");
        assert_eq!(entry["device"], "dux-same-browser");
        assert_eq!(entry["address"], "127.0.0.1");
        assert_eq!(entry["driving"], false);
        assert_eq!(entry["attachments"][0]["kind"], "tab");
        assert_eq!(entry["attachments"][0]["agent"], "s1");
        assert_eq!(entry["attachments"].as_array().map(Vec::len), Some(1));
    }

    lose_while_driving(addr, pty_b, &tab_b).await;
    let delete_as_tab_a = || async {
        let resp = reqwest::Client::new()
            .delete(format!("http://{addr}/api/v1/sessions/s1"))
            .header("x-connection-id", &tab_a)
            .header("x-dux-page", page_a)
            .send()
            .await
            .expect("DELETE session");
        let status = resp.status().as_u16();
        (status, resp.json().await.unwrap_or(serde_json::Value::Null))
    };
    // Nobody drives the row now: tab a asks without having taken it over.
    let (status, refused) = delete_as_tab_a().await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(
        refused["blockers"].as_array().map(Vec::len),
        Some(1),
        "only the lost tab is in the way, once, and tab a is not in its own: {refused}"
    );
    assert_eq!(refused["blockers"][0]["device"], "dux-same-browser");
    assert_eq!(refused["blockers"][0]["driving"], false, "{refused}");

    // Taking the row over ends what the lost tab still counted, though its
    // events connection is still open.
    take_over(addr, &mut pty_a, &tab_a).await;
    let (status, body) = delete_as_tab_a().await;
    assert_eq!(status, 204, "{body}");
}

/// Two tabs naming the same browser id (`?browser=`) are one browser in the
/// agent's count and share a code in the listing, yet the other tab, having
/// driven the agent and lost its socket while looking at it, is still in the
/// way of a delete: the id counts and groups, and decides nothing. A malformed
/// id is no id at all.
#[tokio::test]
async fn tabs_of_one_browser_count_once_but_still_block_each_other() {
    let (addr, _tmp) = boot().await;
    let laptop = "0123456789abcdef0123456789abcdef";
    let (_events_a, tab_a) =
        connect_events_at(addr, &format!("/ws/events?browser={laptop}"), "dux-ua").await;
    let (_events_b, tab_b) =
        connect_events_at(addr, &format!("/ws/events?browser={laptop}"), "dux-ua").await;
    let (_events_c, tab_c) =
        connect_events_at(addr, "/ws/events?browser=not%20an%20id", "dux-ua").await;
    let mut ptys = Vec::new();
    for tab in [&tab_a, &tab_b] {
        ptys.push(
            connect_pty_as(addr, &format!("/ws/sessions/s1/pty?events={tab}"), "dux-ua").await,
        );
    }

    let sessions: serde_json::Value = reqwest::get(format!("http://{addr}/api/v1/sessions"))
        .await
        .expect("GET sessions")
        .json()
        .await
        .unwrap();
    let s1 = sessions
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == "s1"))
        .expect("s1 is listed");
    assert_eq!(s1["remote_viewers"], 1, "two tabs, one browser: {s1}");

    let listed: serde_json::Value =
        reqwest::get(format!("http://{addr}/api/v1/server/connections"))
            .await
            .expect("GET connections")
            .json()
            .await
            .unwrap();
    let browser_of = |tab: &str| {
        listed
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == tab))
            .map_or_else(
                || panic!("{tab} is listed: {listed}"),
                |row| row["browser"].clone(),
            )
    };
    assert_eq!(browser_of(&tab_a), "01234567");
    assert_eq!(browser_of(&tab_b), "01234567");
    assert_eq!(browser_of(&tab_c), serde_json::Value::Null);

    lose_while_driving(addr, ptys.pop().expect("tab b's socket"), &tab_b).await;
    let (status, refused) = delete_agent_as(addr, "s1", Some(&tab_a)).await;
    assert_eq!(status, 409, "the other tab is in the way: {refused}");
}

/// A terminal socket the server cannot link to its tab's events connection (it
/// named none, as one opened before the tab's id arrived does) still counts as
/// the browser it names, so the tab and its terminal are one browser; one that
/// names no browser counts as a browser of its own.
#[tokio::test]
async fn an_unlinked_terminal_socket_counts_as_the_browser_it_names() {
    let (addr, _tmp) = boot().await;
    let laptop = "0123456789abcdef0123456789abcdef";
    let (_events, _tab) =
        connect_events_at(addr, &format!("/ws/events?browser={laptop}"), "dux-ua").await;
    let _pty = connect_pty_as(
        addr,
        &format!("/ws/sessions/s1/pty?browser={laptop}"),
        "dux-ua",
    )
    .await;
    let remote_viewers = || async {
        let sessions: serde_json::Value = reqwest::get(format!("http://{addr}/api/v1/sessions"))
            .await
            .expect("GET sessions")
            .json()
            .await
            .unwrap();
        sessions
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == "s1"))
            .expect("s1 is listed")["remote_viewers"]
            .clone()
    };
    assert_eq!(
        remote_viewers().await,
        1,
        "the tab and its terminal are one browser"
    );

    let _anonymous = connect_pty_as(addr, "/ws/sessions/s1/pty", "dux-ua").await;
    assert_eq!(
        remote_viewers().await,
        2,
        "a socket naming no browser is its own"
    );
}

/// A phone whose terminal socket was lost while it drove the agent and its
/// owner was looking at it (the last beat said so) still protects that agent
/// for the grace, even once its events socket is reaped too; one whose page
/// was not being looked at does not, one whose socket was closed cleanly
/// releases it at once, and one that never drove the agent leaves nothing
/// behind, whatever its beat said.
#[tokio::test]
async fn a_phone_that_parked_its_terminal_while_looking_at_it_still_blocks_a_delete() {
    let (addr, _tmp) = boot_with_extra_sessions(&["s2", "s3", "s4"]).await;
    // (agent, it drove the agent, the last beat looked at it, the socket
    // closed cleanly)
    let mut phones = Vec::new();
    for (agent, drove, viewed, clean) in [
        ("s1", true, true, false),
        ("s2", true, false, false),
        ("s3", true, true, true),
        ("s4", false, true, false),
    ] {
        let (events, phone) = connect_events_as(addr, "dux-test-phone").await;
        let mut pty = connect_pty_as(
            addr,
            &format!("/ws/sessions/{agent}/pty?events={phone}"),
            "dux-test-phone",
        )
        .await;
        if drove {
            take_over(addr, &mut pty, &phone).await;
        }
        pty.send(Message::Text(
            format!(r#"{{"beat":1,"viewed":{viewed}}}"#).into(),
        ))
        .await
        .unwrap();
        next_event_frame(&mut pty, "beat", Duration::from_secs(8))
            .await
            .expect("the beat is answered");
        if clean {
            pty.close(None).await.unwrap();
        } else {
            drop(pty);
        }
        phones.push((events, phone));
    }
    let first_phone = phones[0].1.clone();
    // Every phone's events socket is lost too, never closed: the connection
    // just stops, as a reap sees it.
    drop(phones);
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(
        delete_agent_once_free(addr, "s2", None).await,
        204,
        "the agent the phone was not looking at is free once its socket was lost"
    );
    assert_eq!(
        delete_agent_once_free(addr, "s3", None).await,
        204,
        "a cleanly closed socket releases its agent at once"
    );
    assert_eq!(
        delete_agent_as(addr, "s4", None).await.0,
        204,
        "a phone that never drove the agent is in nobody's way, looked at or not"
    );
    let (status, refused) = delete_agent_as(addr, "s1", None).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["blockers"][0]["device"], "dux-test-phone");
    assert_eq!(refused["blockers"][0]["driving"], false);

    // The phone comes back: its new events socket names the one it lost, so
    // the agent it was looking at is its own again, not in its own way.
    let (_back, phone) = connect_events_at(
        addr,
        &format!("/ws/events?after={first_phone}"),
        "dux-test-phone",
    )
    .await;
    assert_eq!(delete_agent_once_free(addr, "s1", Some(&phone)).await, 204);
}

/// An events socket opened at `path` (query included) presenting
/// `user_agent`, with its connection id.
async fn connect_events_at(addr: SocketAddr, path: &str, user_agent: &str) -> (ClientWs, String) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("build the websocket request");
    request.headers_mut().insert(
        "user-agent",
        user_agent.parse().expect("a valid user agent header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("open the websocket");
    let hello = next_event_frame(&mut ws, "connected", Duration::from_secs(5))
        .await
        .expect("the connected frame");
    (
        ws,
        hello["id"]
            .as_str()
            .expect("the hello frame carries a connection id")
            .to_string(),
    )
}

/// A created standalone agent's wire shape: a folder workspace at `folder_path`
/// with none of the git fields a screen could mistake for a branch.
fn assert_a_folder_workspace(body: &serde_json::Value, folder_path: &str) {
    assert_eq!(body["workspace"]["kind"].as_str(), Some("folder"));
    assert_eq!(body["workspace"]["folder_path"].as_str(), Some(folder_path));
    for absent in [
        "branch_name",
        "initial_branch",
        "source_branch",
        "project_id",
    ] {
        assert!(
            body["workspace"][absent].is_null(),
            "{absent} must not exist on a folder workspace, got {body}"
        );
    }
    assert_eq!(body["title"].as_str(), Some("notes"));
}

/// Every branch-identity route refuses the standalone agent `id`, saying what
/// the agent is.
async fn every_branch_route_refuses_a_standalone_agent(
    client: &reqwest::Client,
    addr: SocketAddr,
    id: &str,
) {
    for (method, path) in [
        ("POST", format!("/api/v1/sessions/{id}/git/push")),
        ("POST", format!("/api/v1/sessions/{id}/git/pull")),
    ] {
        let resp = client
            .request(
                method.parse().expect("a valid HTTP method"),
                format!("http://{addr}{path}"),
            )
            .send()
            .await
            .expect("git route");
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        assert!(
            (400..500).contains(&status),
            "{path} must refuse a standalone agent, got {status}: {text}"
        );
        assert!(
            text.contains("standalone agent"),
            "{path} must say what this agent is, got {text}"
        );
    }
}

/// THE WHOLE JOURNEY for a standalone agent, over the real HTTP surface: create
/// it in a plain folder, see it on the wire as a folder workspace, watch every
/// branch-identity route refuse it, and delete it without the folder being
/// touched.
///
/// End to end deliberately. Each half is unit-tested, but the thing a user
/// actually does crosses the REST layer, the engine actor, the create worker and
/// the spine projection, and the failure this guards against (an empty branch
/// field arriving at a screen, or a delete removing the folder) only shows up
/// once those are joined.
#[tokio::test]
async fn a_standalone_agent_runs_in_a_plain_folder_and_survives_delete_untouched() {
    let (addr, _tmp) = boot_for_create_agent().await;
    // A PLAIN folder: no repository anywhere near it. That is the ordinary case
    // and the one the add-project validator would have rejected.
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("notes.txt"), "mine\n").expect("seed a file");
    let folder_path = folder.path().to_string_lossy().to_string();

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .json(&serde_json::json!({
            "kind": "standalone",
            "folder": folder_path,
            "name": "notes",
        }))
        .send()
        .await
        .expect("POST create");
    // A plain folder is the ordinary case for a standalone agent.
    let body = created_session(addr, resp).await;
    let id = body["id"].as_str().expect("created session id").to_string();

    // THE WIRE SHAPE: a folder workspace, and NO git fields to be mistaken for
    // a branch. This is the guarantee the tagged union exists for.
    assert_a_folder_workspace(&body, &folder_path);

    // It joins the ordinary flat agent list, and no sidebar group claims it.
    assert!(
        wait_for_workspace(addr, |v| {
            let listed = v["sessions"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["id"].as_str() == Some(id.as_str())));
            let grouped = v["sidebar"]["groups"].as_array().is_some_and(|groups| {
                groups.iter().any(|g| {
                    g["session_ids"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|i| i.as_str() == Some(id.as_str())))
                })
            });
            listed && !grouped
        })
        .await,
        "a standalone agent belongs to no project group, and must still be listed"
    );

    // EVERY branch-identity route refuses it on the server. Hiding the buttons
    // is not an answer when each of these is reachable from a command line.
    every_branch_route_refuses_a_standalone_agent(&client, addr, &id).await;

    // A worktree-removing delete is refused OUT LOUD rather than quietly
    // downgraded: silent success theater about a destructive request is how a
    // user comes to believe dux cleaned something up.
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/{id}?delete_worktree=true"
        ))
        .send()
        .await
        .expect("DELETE with removal");
    assert!(
        (400..500).contains(&resp.status().as_u16()),
        "asking dux to remove the user's folder must be refused"
    );
    assert!(
        folder.path().exists(),
        "and the folder must still be there afterwards"
    );

    // The ordinary delete removes dux's record and nothing else.
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/{id}"))
        .send()
        .await
        .expect("DELETE session");
    assert_eq!(resp.status().as_u16(), 204);
    assert!(
        wait_for_workspace(addr, |v| {
            v["sessions"]
                .as_array()
                .is_some_and(|s| s.iter().all(|s| s["id"].as_str() != Some(id.as_str())))
        })
        .await,
        "the agent record must be gone"
    );
    // THE PIN: the folder and its contents are exactly as they were.
    assert!(folder.path().exists(), "the folder must survive the delete");
    assert_eq!(
        std::fs::read_to_string(folder.path().join("notes.txt")).expect("the file survives"),
        "mine\n",
        "and so must everything in it"
    );
}

/// A second standalone agent in a folder that already has one is accepted.
#[tokio::test]
async fn a_second_standalone_agent_in_one_folder_is_accepted_over_http() {
    let (addr, _tmp) = boot_for_create_agent().await;
    let folder = tempfile::tempdir().expect("folder");
    let folder_path = folder.path().to_string_lossy().to_string();
    let client = reqwest::Client::new();

    let first = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .json(&serde_json::json!({"kind":"standalone","folder":folder_path}))
        .send()
        .await
        .expect("POST create");
    let id = created_session(addr, first).await["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert!(
        wait_for_workspace(addr, |v| {
            v["sessions"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["id"].as_str() == Some(id.as_str())))
        })
        .await,
        "the first agent has to be registered before the second is asked for"
    );

    let second = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .json(&serde_json::json!({"kind":"standalone","folder":folder_path}))
        .send()
        .await
        .expect("POST create");
    let second = created_session(addr, second).await;
    assert_ne!(second["id"].as_str(), Some(id.as_str()));
}

/// `POST /api/v1/sessions` (kind=new) answers at once with the record that
/// follows the create on its worker, which ends naming the new agent, and its
/// status toasts are scoped to the originating connection (`X-Connection-Id`):
/// the originating `/ws/events` sees the create status, a different connection
/// does not.
#[tokio::test]
async fn rest_create_session_answers_its_record_and_scopes_status() {
    let (addr, _tmp) = boot_for_create_agent().await;
    let (mut ws_a, id_a) = connect_events(addr).await;
    let (mut ws_b, _id_b) = connect_events(addr).await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("x-connection-id", &id_a)
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"scoped"}))
        .send()
        .await
        .expect("POST create");
    let operation = resp
        .headers()
        .get("x-dux-operation")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let op = followed(resp).await;
    assert_eq!(operation.as_deref(), Some(op.as_str()));
    let record = operation_outcome(addr, &op).await;
    assert_eq!(record["kind"], "agent.create");
    assert_eq!(record["state"], "succeeded", "{record}");
    let new_id = record["created"][0].as_str().expect("the created agent");
    let body: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/{new_id}"))
        .send()
        .await
        .expect("GET session")
        .json()
        .await
        .expect("session json");
    assert_eq!(body["workspace"]["kind"].as_str(), Some("managed"));
    assert_eq!(body["workspace"]["project_id"].as_str(), Some("p1"));

    // The originating connection sees the create's status…
    assert!(
        saw_status(&mut ws_a, "Creating a new agent", Duration::from_secs(8)).await,
        "the originating connection must see the scoped create status"
    );
    // …but a different connection must NOT (the toast is scoped to id_a).
    assert!(
        !saw_status(
            &mut ws_b,
            "Creating a new agent",
            Duration::from_millis(800)
        )
        .await,
        "a different connection must not receive the scoped create status"
    );

    // Followed as an operation, the create answers its id at once, and the
    // record ends on the create's own sentence and names the agent it made.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions?operation=1"))
        .header("x-connection-id", &id_a)
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"followed"}))
        .send()
        .await
        .expect("POST create");
    let op = followed(resp).await;
    let record = operation_outcome(addr, &op).await;
    assert_eq!(record["kind"], "agent.create");
    assert_eq!(record["state"], "succeeded");
    let created = record["created"][0].as_str().expect("the created agent");
    assert!(
        wait_for_workspace(addr, |spine| spine["sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|s| s["id"] == created)))
        .await,
        "the record names an agent the workspace lists"
    );
    assert_eq!(
        record["message"],
        "Created claude agent \"followed\" in project \"p1-name\". The new worktree is ready in a fresh session."
    );
    // The new row says it, so the browser is sent no final: the create's busy is
    // taken down under the record's id instead.
    assert!(
        wait_for_frame_text(&mut ws_a, Duration::from_secs(8), |frame| {
            frame["event"] == "status_cleared" && frame["key"] == op.as_str()
        })
        .await
        .is_some(),
        "the posting connection's busy for the create is taken down"
    );

    // A change sent by a client with no connection of its own, as the
    // command line is, raises its status for everybody watching.
    // A delete that keeps the worktree ends at once, and answers 204.
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/{new_id}"))
        .send()
        .await
        .expect("DELETE session");
    assert_eq!(resp.status().as_u16(), 204);
    for ws in [&mut ws_a, &mut ws_b] {
        assert!(
            saw_status_with(
                ws,
                &["\"scope\":\"all\"", "Deleted"],
                Duration::from_secs(8)
            )
            .await,
            "every connection hears the delete a client with no connection made"
        );
    }
}

/// A create still running answers `202` with its record at once, a retry under
/// the same `Idempotency-Key` answers that same record while it runs, and when it
/// ends its busy is taken down on the events socket under the record's id and the
/// record ends succeeded. The clearing frame is pinned to that id so the busy
/// emitted during dispatch cannot satisfy the assertion.
///
/// The create is an ordinary, valid one parked on a FIFO its startup command
/// reads, which runs before the session is announced, so it is provably still
/// running for as long as the test holds the gate shut.
#[tokio::test]
async fn rest_create_session_running_answers_its_record_and_a_retry_the_same_one() {
    let gate = tempfile::tempdir().unwrap();
    let gate_path = gate.path().join("startup-gate");
    let made = std::process::Command::new("mkfifo")
        .arg(&gate_path)
        .status()
        .expect("spawn mkfifo");
    assert!(made.success(), "mkfifo {} failed", gate_path.display());

    let (addr, _tmp) = boot_for_create_agent_with(|engine, _| {
        // Pin the shell so the gate command is interpreted identically
        // everywhere, rather than depending on the host's login shell.
        engine.config.startup_command_terminal.command = "sh".to_string();
        engine.config.startup_command_terminal.args = vec!["-c".to_string()];
        for project in &mut engine.projects {
            project.startup_command = Some(format!("cat {}", gate_path.display()));
        }
    })
    .await;
    // Connect BEFORE the POST: the create's busy is emitted during the dispatch,
    // so a socket opened afterwards could miss the operation entirely.
    let (mut ws, conn_id) = connect_events(addr).await;

    let body = serde_json::json!({
        "kind": "new",
        "project_id": "p1",
        "name": "deferred",
    });
    let started = std::time::Instant::now();
    let op_id = running_create(addr, &conn_id, "/api/v1/sessions", Some("gated-1"), &body).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the create must answer at once, took {:?}",
        started.elapsed()
    );
    let again = running_create(addr, &conn_id, "/api/v1/sessions", Some("gated-1"), &body).await;
    assert_eq!(
        again, op_id,
        "a retry under the same key answers the same record"
    );

    release_gate(gate_path).await;
    assert!(
        wait_for_frame_text(&mut ws, Duration::from_secs(8), |frame| {
            frame["event"] == "status_cleared" && frame["key"] == op_id.as_str()
        })
        .await
        .is_some(),
        "the create's busy must be taken down under the id the 202 handed out"
    );
    let record = operation_outcome(addr, &op_id).await;
    assert_eq!(record["state"], "succeeded", "{record}");
}

/// A create whose worker FAILS is answered at once with its record, and that
/// record ends failed in git's own words; nothing waits for the failure.
///
/// The agent name nests under an existing branch, which git refuses as a ref it
/// cannot lock, so the create can never persist a session.
#[tokio::test]
async fn rest_create_session_that_fails_answers_its_record_at_once() {
    let (addr, tmp) = boot_for_create_agent_with(|_, _| {}).await;
    // A branch for the requested name to collide with, in the repo the fixture
    // registered as project `p1`.
    let ok = dux_core::test_git::fixture_git()
        .args(["branch", "blocked"])
        .current_dir(tmp.path())
        .status()
        .expect("spawn git")
        .success();
    assert!(ok, "creating the colliding branch failed");

    let record = created_and_followed(
        addr,
        None,
        "/api/v1/sessions",
        serde_json::json!({
            "kind": "new",
            "project_id": "p1",
            "name": "blocked/child",
        }),
    )
    .await;
    assert_eq!(record["kind"], "agent.create");
    assert_eq!(record["state"], "failed", "{record}");
    assert!(
        record["message"]
            .as_str()
            .unwrap()
            .contains("blocked/child"),
        "the record carries the failure's own message: {record}"
    );
}

/// Gives the project at `root` an origin at `origin` that has a commit `root` lacks, made
/// through a clone at `other`, after `root` made one of its own, fetches it, and leaves an
/// uncommitted file in `root`'s checkout; creates pull first.
fn diverge_project(
    engine: &mut dux_core::engine::Engine,
    root: &std::path::Path,
    origin: &std::path::Path,
    other: &std::path::Path,
) {
    let git = |dir: &std::path::Path, args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed in {}", dir.display());
    };
    git(origin, &["init", "-q", "--bare", "-b", "main"]);
    let remote = origin.to_string_lossy().into_owned();
    git(root, &["remote", "add", "origin", &remote]);
    git(root, &["push", "-q", "origin", "main"]);
    std::fs::write(root.join("local.txt"), "local\n").expect("write file");
    git(root, &["add", "local.txt"]);
    git(root, &["commit", "-q", "-m", "local"]);
    git(other, &["clone", "-q", &remote, "."]);
    git(other, &["config", "user.email", "t@example.com"]);
    git(other, &["config", "user.name", "t"]);
    std::fs::write(other.join("origin.txt"), "origin\n").expect("write file");
    git(other, &["add", "origin.txt"]);
    git(other, &["commit", "-q", "-m", "origin"]);
    git(other, &["push", "-q", "origin", "main"]);
    git(root, &["fetch", "-q", "origin"]);
    engine.config.defaults.pull_before_creating_agent_by_default = true;
    // dux's own state lives in this folder too; only the files above are the project's.
    std::fs::create_dir_all(root.join(".git/info")).expect("create .git/info");
    std::fs::write(
        root.join(".git/info/exclude"),
        "/*\n!/f.txt\n!/local.txt\n!/origin.txt\n!/mine.txt\n",
    )
    .expect("write exclude");
    std::fs::write(root.join("mine.txt"), "uncommitted\n").expect("write file");
}

/// The folder of the agent named `name`, from the project's worktree list.
fn agent_folder(project: &std::path::Path, name: &str) -> std::path::PathBuf {
    let listing = dux_core::test_git::fixture_git()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(project)
        .output()
        .expect("spawn git");
    let listing = String::from_utf8_lossy(&listing.stdout);
    listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .find(|path| path.ends_with(name))
        .unwrap_or_else(|| panic!("the agent has a folder: {listing}"))
        .into()
}

/// A person creates an agent in a project whose leading branch and origin's copy have each
/// moved on, without asking to copy uncommitted changes: the create succeeds, its record
/// says where the agent started in a sentence and nothing about copying, and the agent's
/// folder holds origin's latest code while the project's own branch and change are untouched.
#[tokio::test]
async fn rest_create_session_from_a_diverged_project_starts_from_origins_latest() {
    let origin = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (origin_path, other_path) = (origin.path().to_path_buf(), other.path().to_path_buf());
    let (addr, tmp) = boot_for_create_agent_with(|engine, root| {
        diverge_project(engine, root, &origin_path, &other_path);
    })
    .await;

    let record = created_and_followed(
        addr,
        None,
        "/api/v1/sessions",
        serde_json::json!({"kind": "new", "project_id": "p1", "name": "from-origin"}),
    )
    .await;

    assert_eq!(record["state"], "succeeded", "{record}");
    assert_eq!(
        record["message"].as_str().unwrap(),
        "Created claude agent \"from-origin\" in project \"p1-name\". The new worktree is ready in a fresh session. \
         \"main\" has 1 commit that origin lacks and origin has 1 commit that \"main\" lacks, so the agent started from origin's latest and \"main\" was left as it is. \
         To bring the project's checkout in line with origin, open a terminal on the project and merge or rebase it."
    );
    let folder = agent_folder(tmp.path(), "from-origin");
    assert!(folder.join("origin.txt").exists());
    assert!(!folder.join("local.txt").exists());
    assert!(
        tmp.path().join("local.txt").exists(),
        "the project keeps its own commit"
    );
    assert!(
        !tmp.path().join("origin.txt").exists(),
        "the project checkout did not move"
    );
    assert!(
        tmp.path().join("mine.txt").exists() && !folder.join("mine.txt").exists(),
        "the uncommitted file stayed in the project"
    );
}

/// The same project, with the copy asked for: before creating, the dialog's question about
/// the project answers the warning without asking origin; the create then starts the agent
/// from the local branch with the uncommitted file, and its record says why and that the
/// agent is behind origin.
#[tokio::test]
async fn rest_create_session_that_copies_from_a_diverged_project_starts_from_the_local_branch() {
    let origin = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (origin_path, other_path) = (origin.path().to_path_buf(), other.path().to_path_buf());
    let (addr, tmp) = boot_for_create_agent_with(|engine, root| {
        diverge_project(engine, root, &origin_path, &other_path);
    })
    .await;

    let outlook: serde_json::Value = reqwest::Client::new()
        .get(format!(
            "http://{addr}/api/v1/projects/p1/new-agent-outlook"
        ))
        .send()
        .await
        .expect("GET outlook")
        .json()
        .await
        .expect("outlook body");
    assert_eq!(
        outlook["copy_changes_warning"],
        serde_json::json!([
            "The agent will start from the local ",
            {"name": "main", "quoted": true},
            ", behind origin, so that the uncommitted changes in the project checkout can be copied into it: ",
            {"name": "main", "quoted": true},
            " has 1 commit that origin lacks and origin has 1 commit that ",
            {"name": "main", "quoted": true},
            " lacks. Untick the box to start it from origin's latest instead."
        ]),
        "{outlook}"
    );
    assert_eq!(
        outlook["uncommitted_files"], 1,
        "the box names the file the copy will carry: {outlook}"
    );

    let record = created_and_followed(
        addr,
        None,
        "/api/v1/sessions",
        serde_json::json!({
            "kind": "new",
            "project_id": "p1",
            "name": "with-changes",
            "copy_uncommitted_changes": true,
        }),
    )
    .await;

    assert_eq!(record["state"], "succeeded", "{record}");
    assert_eq!(
        record["message"].as_str().unwrap(),
        "Created claude agent \"with-changes\" in project \"p1-name\". The new worktree is ready in a fresh session. \
         The agent started from the local \"main\" so that the project checkout's uncommitted changes could be copied into it, and as \"main\" has 1 commit that origin lacks and origin has 1 commit that \"main\" lacks, the agent is behind origin. \
         To bring in origin's commits, open a terminal on the agent and merge or rebase its branch."
    );
    let folder = agent_folder(tmp.path(), "with-changes");
    assert!(folder.join("local.txt").exists());
    assert!(!folder.join("origin.txt").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("mine.txt")).unwrap(),
        "uncommitted\n"
    );
}

/// A create that does not pull starts from the local branch anyway, so the dialog has no
/// warning to give however far the branch and origin have moved apart.
#[tokio::test]
async fn the_new_agent_outlook_has_no_warning_when_creates_do_not_pull() {
    let origin = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (origin_path, other_path) = (origin.path().to_path_buf(), other.path().to_path_buf());
    let (addr, _tmp) = boot_for_create_agent_with(|engine, root| {
        diverge_project(engine, root, &origin_path, &other_path);
        engine.config.defaults.pull_before_creating_agent_by_default = false;
    })
    .await;

    let outlook: serde_json::Value = reqwest::Client::new()
        .get(format!(
            "http://{addr}/api/v1/projects/p1/new-agent-outlook"
        ))
        .send()
        .await
        .expect("GET outlook")
        .json()
        .await
        .expect("outlook body");
    assert_eq!(
        outlook,
        serde_json::json!({"copy_changes_warning": null, "uncommitted_files": 1}),
        "the checkout holds one uncommitted file: {outlook}"
    );
}

/// With nothing uncommitted in the checkout there is nothing to warn of, diverged or not.
#[tokio::test]
async fn the_new_agent_outlook_has_no_warning_without_uncommitted_changes() {
    let origin = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let (origin_path, other_path) = (origin.path().to_path_buf(), other.path().to_path_buf());
    let (addr, _tmp) = boot_for_create_agent_with(|engine, root| {
        diverge_project(engine, root, &origin_path, &other_path);
        std::fs::remove_file(root.join("mine.txt")).expect("remove file");
    })
    .await;

    let outlook: serde_json::Value = reqwest::Client::new()
        .get(format!(
            "http://{addr}/api/v1/projects/p1/new-agent-outlook"
        ))
        .send()
        .await
        .expect("GET outlook")
        .json()
        .await
        .expect("outlook body");
    assert_eq!(
        outlook,
        serde_json::json!({"copy_changes_warning": null, "uncommitted_files": 0}),
        "{outlook}"
    );
}

/// The from-PR create answers at once with the record that follows its lookup
/// and then the create the lookup hands off to. The repository has no remote,
/// so the lookup cannot resolve and the record ends on its failure.
#[tokio::test]
async fn rest_create_session_from_pr_answers_its_record_at_once() {
    let (addr, _tmp) = boot_for_create_agent_with(|engine, dir| {
        // The gate the dispatch checks, preset so the POST cannot race the boot
        // probe; the probe itself is pointed at the stand-in gh, so enabling the
        // integration never runs a real gh.
        engine.github_integration_enabled = true;
        engine.gh_status = dux_core::model::GhStatus::Available;
        engine.gh_probe.program =
            dux_core::gh::probe_test_support::stand_in_gh_serving(dir, &["github.com"]).into();
    })
    .await;

    // Unfollowed and followed alike, the create answers its record at once and
    // the record resolves to the lookup's failure.
    for (path, name) in [
        ("/api/v1/sessions", "unfollowed-from-pr"),
        ("/api/v1/sessions?operation=1", "followed-from-pr"),
    ] {
        let record = created_and_followed(
            addr,
            None,
            path,
            serde_json::json!({
                "kind": "from_pr",
                "project_id": "p1",
                "pr": "#42",
                "name": name,
            }),
        )
        .await;
        assert_eq!(record["kind"], "agent.create", "{path}");
        assert_eq!(record["state"], "failed", "{path}");
        assert!(
            record["message"]
                .as_str()
                .unwrap()
                .contains("does not have a GitHub origin remote"),
            "{path}: {record}"
        );
    }
}

/// A worker-backed add that FAILS answers at once with its record, which ends
/// on the worker's message, AND that same failure reaches the posting
/// connection on the events socket.
///
/// The folder is read-only, which the path validator accepts (a plain existing
/// directory outside any repository) and the worker's `git init` then fails on,
/// so no project is ever registered.
#[tokio::test]
async fn rest_add_project_that_fails_answers_its_record_at_once() {
    let (addr, _tmp) = boot_for_create_agent_with(|_, _| {}).await;
    let folder = dux_core::test_scratch::ScratchDir::new();
    if !make_unwritable(folder.path()) {
        // Running as root: CAP_DAC_OVERRIDE ignores the mode bits, `git init`
        // would succeed and the add would resolve. There is nothing to assert.
        return;
    }
    // Connect BEFORE the POST: the add's statuses are scoped to this connection
    // and start flowing during the dispatch.
    let (mut ws, conn_id) = connect_events(addr).await;

    let mut records = Vec::new();
    for path in ["/api/v1/projects", "/api/v1/projects?operation=1"] {
        records.push(
            created_and_followed(
                addr,
                Some(&conn_id),
                path,
                serde_json::json!({
                    "path": folder.path().to_string_lossy(),
                    "init_repo": true,
                }),
            )
            .await,
        );
    }
    let on_the_socket = saw_status_with(
        &mut ws,
        &["\"tone\":\"error\"", "init failed"],
        Duration::from_secs(8),
    )
    .await;
    restore_writable(folder.path());
    for record in records {
        assert_eq!(record["kind"], "project.add");
        assert_eq!(record["state"], "failed", "{record}");
        assert!(
            record["message"].as_str().unwrap().contains("init failed"),
            "{record}"
        );
    }
    assert!(
        on_the_socket,
        "the same failure must reach the posting connection"
    );
}

/// POST a create, attributed to a connection when `conn_id` names one, assert
/// it answered `202` with its record at once, and read that record until it
/// has an outcome.
async fn created_and_followed(
    addr: SocketAddr,
    conn_id: Option<&str>,
    path: &str,
    body: serde_json::Value,
) -> serde_json::Value {
    let mut request = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .json(&body);
    if let Some(conn_id) = conn_id {
        request = request.header("x-connection-id", conn_id);
    }
    let started = std::time::Instant::now();
    let resp = request.send().await.expect("POST create");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{path} must answer at once, took {:?}",
        started.elapsed()
    );
    let op = followed(resp).await;
    operation_outcome(addr, &op).await
}

/// POST a create that is still running when it answers, assert it answered
/// `202` with its running record, named in `x-dux-operation` too, and hand
/// back the record's id.
async fn running_create(
    addr: SocketAddr,
    conn_id: &str,
    path: &str,
    key: Option<&str>,
    body: &serde_json::Value,
) -> String {
    let mut request = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .header("x-connection-id", conn_id)
        .json(body);
    if let Some(key) = key {
        request = request.header("idempotency-key", key);
    }
    let resp = request.send().await.expect("POST create");
    let status = resp.status().as_u16();
    let operation = resp
        .headers()
        .get("x-dux-operation")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let parsed: serde_json::Value = resp.json().await.expect("202 json body");
    assert_eq!(status, 202, "the create is still running, got {parsed}");
    assert_eq!(parsed["state"], "running", "{parsed}");
    let id = parsed["id"].as_str().expect("the record's id").to_string();
    assert_eq!(operation.as_deref(), Some(id.as_str()));
    id
}

/// Take every write bit off `dir`, and report whether that actually made it
/// unwritable. It does not under root, whose `CAP_DAC_OVERRIDE` ignores the mode
/// bits entirely, so the probe writes a file rather than trusting the chmod.
fn make_unwritable(dir: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let probe = dir.join(".write-probe");
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            restore_writable(dir);
            false
        }
        Err(_) => true,
    }
}

/// Put the write bits back so the `TempDir` can clean itself up.
fn restore_writable(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
}

/// A retried `POST /api/v1/sessions` carrying the same `Idempotency-Key` returns
/// the SAME session (200 replay) and does NOT create a second one.
#[tokio::test]
async fn rest_create_session_idempotency_replays_same_session() {
    let (addr, _tmp) = boot_for_create_agent().await;
    let client = reqwest::Client::new();

    let first = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("idempotency-key", "abc-123")
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"idem"}))
        .send()
        .await
        .expect("first create");
    let first_record = operation_outcome(addr, &followed(first).await).await;
    assert_eq!(first_record["state"], "succeeded", "{first_record}");
    let id1 = first_record["created"][0].as_str().unwrap().to_string();

    let second = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("idempotency-key", "abc-123")
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"idem"}))
        .send()
        .await
        .expect("second create");
    assert_eq!(
        second.status().as_u16(),
        200,
        "an idempotent replay returns 200, not a second 201"
    );
    let second_body: serde_json::Value = second.json().await.unwrap();
    assert_eq!(
        second_body["id"].as_str(),
        Some(id1.as_str()),
        "the replay must return the same session id"
    );

    // Exactly one session exists under p1: the replay created nothing new.
    let sessions: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let p1_count = sessions.as_array().map_or(0, |arr| {
        arr.iter()
            .filter(|s| s["workspace"]["project_id"].as_str() == Some("p1"))
            .count()
    });
    assert_eq!(p1_count, 1, "idempotent replay must not create a duplicate");

    // Followed as an operation, the key is kept just the same: a retry, while
    // the create runs or after it ended, answers the first record and creates
    // nothing.
    let followed_create = || {
        client
            .post(format!("http://{addr}/api/v1/sessions?operation=1"))
            .header("idempotency-key", "followed-1")
            .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"followed"}))
            .send()
    };
    let op = followed(followed_create().await.expect("followed create")).await;
    let again = followed(followed_create().await.expect("a retry")).await;
    assert_eq!(again, op, "the retry answers the first record");
    let record = operation_outcome(addr, &op).await;
    assert_eq!(record["state"], "succeeded", "{record}");
    let after = followed(followed_create().await.expect("a later retry")).await;
    assert_eq!(
        after, op,
        "a retry after it ended still answers the first record"
    );
    let unfollowed = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("idempotency-key", "followed-1")
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"followed"}))
        .send()
        .await
        .expect("an unfollowed retry");
    assert_eq!(unfollowed.status().as_u16(), 200);
    let replayed: serde_json::Value = unfollowed.json().await.unwrap();
    assert_eq!(
        replayed["id"], record["created"][0],
        "an unfollowed retry answers the agent the followed create made"
    );
    let sessions: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let count = sessions.as_array().map_or(0, |arr| {
        arr.iter()
            .filter(|s| s["workspace"]["project_id"].as_str() == Some("p1"))
            .count()
    });
    assert_eq!(count, 2, "the followed retries created nothing");
}

/// A create answered with its running record and sent again under the same
/// key after that record would have been pruned answers the agent the first
/// create made, and creates nothing.
#[tokio::test]
async fn rest_create_session_repeated_after_its_record_is_pruned_answers_the_agent() {
    let (addr, _tmp) = boot_for_create_agent_with(|engine, _| {
        engine.config.server.operation_retention_seconds = 0;
    })
    .await;
    let client = reqwest::Client::new();
    let create = || {
        client
            .post(format!("http://{addr}/api/v1/sessions"))
            .header("idempotency-key", "pruned-1")
            .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"pruned"}))
            .send()
    };
    let op = followed(create().await.expect("first create")).await;
    let mut ended = false;
    for _ in 0..15 {
        let resp = client
            .get(format!(
                "http://{addr}/api/v1/operations/{op}?wait_seconds=2"
            ))
            .send()
            .await
            .expect("GET operation");
        if resp.status().as_u16() == 404 {
            ended = true;
            break;
        }
        let record: serde_json::Value = resp.json().await.expect("the record");
        if record["state"] != "running" {
            assert_eq!(record["state"], "succeeded", "{record}");
            ended = true;
            break;
        }
    }
    assert!(ended, "the create never ended");
    let p1_sessions = || async {
        let sessions: serde_json::Value = client
            .get(format!("http://{addr}/api/v1/sessions"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        sessions.as_array().map_or_else(Vec::new, |all| {
            all.iter()
                .filter(|s| s["workspace"]["project_id"].as_str() == Some("p1"))
                .map(|s| s["id"].clone())
                .collect()
        })
    };
    let made = p1_sessions().await;
    assert_eq!(made.len(), 1, "{made:?}");

    let again = create().await.expect("the repeated create");
    let status = again.status().as_u16();
    let body: serde_json::Value = again.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], made[0], "{body}");
    assert_eq!(
        p1_sessions().await,
        made,
        "the repeated create made nothing"
    );
}

/// Like `boot()`, but seeds TWO sessions (`s1`, `s2`) under `p1`, so the nested
/// terminal PTY socket's session-ownership enforcement can be exercised (a `:tid`
/// created under `s1` must be rejected on the `s2` path).
async fn boot_two_sessions() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1-name".to_string()),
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
                "p1",
                "feat",
                root.to_string_lossy().as_ref(),
            ))
            .expect("save the test agent");
        store
            .create_session(&sample_session(
                "s2",
                "p1",
                "feat2",
                root.to_string_lossy().as_ref(),
            ))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

/// Create a companion terminal on `session_id` over REST and return its id.
async fn create_terminal_via_rest(addr: SocketAddr, session_id: &str) -> String {
    create_terminal_at(addr, &format!("/api/v1/sessions/{session_id}/terminals")).await
}

/// POST `path`, a terminal-create route, and return the new terminal's id.
async fn create_terminal_at(addr: SocketAddr, path: &str) -> String {
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}{path}"))
        .send()
        .await
        .expect("send the request");
    assert_eq!(resp.status().as_u16(), 201, "terminal create should be 201");
    let body: serde_json::Value = resp.json().await.expect("the response body is JSON");
    body["terminal_id"]
        .as_str()
        .expect("terminal_id in create response")
        .to_string()
}

/// The nested agent PTY socket (`/ws/sessions/:id/pty`) launches/resumes the
/// provider, replays the repaint, and streams raw PTY bytes both ways: a Binary
/// stdin frame echoes back through the `cat` provider override.
#[tokio::test]
async fn nested_agent_pty_socket_streams_bytes() {
    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");

    // Claim sizing+input ownership first: a non-owner's stdin is dropped (the
    // per-PTY active-owner model), and a fresh socket owns nothing until it sends
    // a size, exactly as the real client does on a foreground attach.
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(
        b"dux-nested-agent-marker\n".to_vec().into(),
    ))
    .await
    .unwrap();

    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains("dux-nested-agent-marker") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&acc).contains("dux-nested-agent-marker"),
        "nested agent PTY socket did not stream; got {} bytes",
        acc.len()
    );
}

#[tokio::test]
async fn first_binary_input_claims_an_unowned_pty_and_announces_its_owner() {
    let (addr, _tmp) = boot().await;
    let (mut events, _) = connect_events(addr).await;
    events
        .send(Message::Text(r#"{"subscribe":["sessions"]}"#.into()))
        .await
        .unwrap();

    let (mut pty, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");
    let hello = next_event_frame(&mut pty, "connected", Duration::from_secs(8))
        .await
        .expect("the pty handshake");
    let connection_id = hello["id"]
        .as_str()
        .expect("the handshake names this connection");

    pty.send(Message::Binary(b"dux-first-input-marker\n".to_vec().into()))
        .await
        .unwrap();
    let echoed = accumulate_until(&mut pty, "dux-first-input-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&echoed).contains("dux-first-input-marker"),
        "first input on an unowned pty must be forwarded"
    );

    let owner = next_event_frame(&mut events, "pty.owner", Duration::from_secs(8))
        .await
        .expect("first input must announce the new owner");
    assert_eq!(owner["id"].as_str(), Some("s1-slot"));
    assert_eq!(owner["owner"].as_str(), Some(connection_id));
}

/// Read Binary frames off `ws` until the accumulated bytes contain `needle` or
/// the deadline passes; returns everything read. Text frames (the `connected`
/// handshake) and pings are skipped, exactly as the browser client ignores them
/// for the purposes of terminal content.
async fn accumulate_until(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    needle: &str,
    within: Duration,
) -> Vec<u8> {
    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains(needle) {
                break;
            }
        }
    }
    acc
}

/// The three halves of the server contract that the web client's take-over
/// leans on, pinned over a real socket.
///
/// Take-over on the web is now a RECONNECT carrying intent: reopen the socket,
/// then let the first resize frame of the new connection claim, flagged. That
/// works because (1) a SECOND connection to a PTY another connection currently
/// owns is still replayed the scrollback on open, which is the only thing that
/// repaints a black viewport (the child's SIGWINCH redraw is a no-op when the
/// size it is handed already matches); (2) a PLAIN resize from that second
/// connection claims NOTHING, which is what stops an ordinary attach from
/// stealing the prompt; and (3) a resize carrying `takeover` DOES claim, so its
/// stdin is forwarded from then on. None of it is obvious from the route code,
/// and a change to any of it would break take-over on the web while every
/// client-side test stayed green.
#[tokio::test]
async fn a_second_pty_connection_is_replayed_scrollback_and_claims_only_by_taking_over() {
    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");

    // Connection A attaches, claims by sizing, and puts something in the
    // scrollback so the replay has content worth asserting on.
    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect first pty socket");
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws_a.send(Message::Binary(b"dux-owner-a-marker\n".to_vec().into()))
        .await
        .unwrap();
    let echoed = accumulate_until(&mut ws_a, "dux-owner-a-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&echoed).contains("dux-owner-a-marker"),
        "the owning connection's stdin never echoed; got {} bytes",
        echoed.len()
    );

    // Connection B attaches while A still owns input. It must be replayed the
    // scrollback unconditionally: this is the frame a reopened socket relies on
    // to repaint after a take-over.
    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect second pty socket");
    let replay = accumulate_until(&mut ws_b, "dux-owner-a-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&replay).contains("dux-owner-a-marker"),
        "a second connection was not replayed the scrollback while another owns the PTY; got {} bytes",
        replay.len()
    );

    // B sends a PLAIN resize, the way any foregrounded attach or window change
    // does. It must claim NOTHING: B's stdin is still dropped server-side, so the
    // ABSENCE of an echo is the proof that attaching did not steal. (A's echo of
    // the same bytes would not appear on B's socket either, so this asserts on a
    // marker only B could have produced.)
    ws_b.send(Message::Text(r#"{"rows":30,"cols":100}"#.into()))
        .await
        .unwrap();
    ws_b.send(Message::Binary(
        b"dux-attach-steal-marker\n".to_vec().into(),
    ))
    .await
    .unwrap();
    let stolen =
        accumulate_until(&mut ws_b, "dux-attach-steal-marker", Duration::from_secs(2)).await;
    assert!(
        !String::from_utf8_lossy(&stolen).contains("dux-attach-steal-marker"),
        "a PLAIN resize from a second connection stole input ownership; attaching \
         must never steal"
    );

    // B now takes over EXPLICITLY. Ownership transfers and its stdin is forwarded
    // from then on; the echo IS the proof that ownership flipped.
    ws_b.send(Message::Text(
        r#"{"rows":30,"cols":100,"takeover":true}"#.into(),
    ))
    .await
    .unwrap();
    ws_b.send(Message::Binary(b"dux-taker-b-marker\n".to_vec().into()))
        .await
        .unwrap();
    let after = accumulate_until(&mut ws_b, "dux-taker-b-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&after).contains("dux-taker-b-marker"),
        "the second connection's flagged take-over did not claim input ownership; \
         got {} bytes",
        after.len()
    );
}

/// THE DELAYED GHOST SUCCESSION, over two real sockets.
///
/// The one press-less re-claim the design keeps is a returning owner succeeding
/// its own dead connection, and it rides an ordinary flagged resize. On a mobile
/// network that frame can arrive seconds late, by which time another device may
/// legitimately own the pty. `expected_owner` is what stops it becoming a steal:
/// the server transfers only when the named predecessor still holds the pty.
///
/// Asserted the same way the take-over test above asserts ownership: by whether
/// the sender's stdin echoes back. A refused claim forwards nothing.
#[tokio::test]
async fn a_flagged_resize_naming_a_stale_expected_owner_does_not_steal_the_pty() {
    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");

    // A attaches and claims by sizing; its `connected` handshake tells it the
    // connection id it is about to become the ghost of.
    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect the first pty socket");
    let hello_a = next_event_frame(&mut ws_a, "connected", Duration::from_secs(8))
        .await
        .expect("the first handshake");
    let ghost_id = hello_a["id"]
        .as_str()
        .expect("the handshake names this connection")
        .to_string();
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    let echoed =
        accumulate_until(&mut ws_a, "dux-ghost-owner-marker", Duration::from_secs(1)).await;
    assert!(
        !String::from_utf8_lossy(&echoed).contains("dux-ghost-owner-marker"),
        "nothing has typed that marker yet"
    );

    // A's socket dies, and B claims the freed pty with a plain resize.
    drop(ws_a);
    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect the second pty socket");
    let _ = next_event_frame(&mut ws_b, "connected", Duration::from_secs(8))
        .await
        .expect("the second handshake");
    // Retry the plain claim until the server has reaped A's socket: until then
    // the pty is still owned by the ghost and B's plain resize is refused, which
    // is the correct behaviour and merely a matter of timing here.
    let mut b_owns = false;
    for attempt in 0..40 {
        ws_b.send(Message::Text(r#"{"rows":30,"cols":100}"#.into()))
            .await
            .unwrap();
        ws_b.send(Message::Binary(
            format!("dux-owner-b-marker-{attempt}\n")
                .into_bytes()
                .into(),
        ))
        .await
        .unwrap();
        let needle = format!("dux-owner-b-marker-{attempt}");
        let seen = accumulate_until(&mut ws_b, &needle, Duration::from_millis(500)).await;
        if String::from_utf8_lossy(&seen).contains(&needle) {
            b_owns = true;
            break;
        }
    }
    assert!(
        b_owns,
        "the second connection must claim the pty once the first one is reaped"
    );

    // A comes back on a fresh socket and its ghost succession finally lands,
    // naming the dead connection it believes still owns the pty. B owns it now,
    // so the claim must be refused whole and A's stdin must still be dropped.
    let (mut ws_c, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect the returning owner's socket");
    let _ = next_event_frame(&mut ws_c, "connected", Duration::from_secs(8))
        .await
        .expect("the returning owner's handshake");
    ws_c.send(Message::Text(
        format!(r#"{{"rows":24,"cols":80,"takeover":true,"expected_owner":"{ghost_id}"}}"#).into(),
    ))
    .await
    .unwrap();
    ws_c.send(Message::Binary(b"dux-stale-ghost-marker\n".to_vec().into()))
        .await
        .unwrap();
    let stolen =
        accumulate_until(&mut ws_c, "dux-stale-ghost-marker", Duration::from_secs(2)).await;
    assert!(
        !String::from_utf8_lossy(&stolen).contains("dux-stale-ghost-marker"),
        "a flagged resize naming a predecessor that no longer owns the pty stole \
         input ownership; only a pressed take-over may do that"
    );

    // And the PRESSED take-over, which names no expectation, still wins.
    ws_c.send(Message::Text(
        r#"{"rows":24,"cols":80,"takeover":true}"#.into(),
    ))
    .await
    .unwrap();
    ws_c.send(Message::Binary(b"dux-pressed-marker\n".to_vec().into()))
        .await
        .unwrap();
    let after = accumulate_until(&mut ws_c, "dux-pressed-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&after).contains("dux-pressed-marker"),
        "a pressed take-over carries no expectation and must still claim; got {} bytes",
        after.len()
    );
}

/// The periodic frame the browser sends is ANSWERED, which is what lets it
/// measure a round trip and force a plain reconnect when a socket has silently
/// half-died. The answer echoes the client's own number, so an answer to a stale
/// beat cannot be counted as an answer to the current one.
#[tokio::test]
async fn a_beat_frame_is_answered_with_the_same_number() {
    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect the pty socket");
    let _ = next_event_frame(&mut ws, "connected", Duration::from_secs(8))
        .await
        .expect("the handshake");

    // A WATCHER's beat: `viewed` false, and it must still be answered.
    ws.send(Message::Text(r#"{"beat":41,"viewed":false}"#.into()))
        .await
        .unwrap();
    let answer = next_event_frame(&mut ws, "beat", Duration::from_secs(8))
        .await
        .expect("a watcher's beat must be answered too");
    assert_eq!(answer["n"].as_u64(), Some(41));

    // And the owner's, carrying the viewed half.
    ws.send(Message::Text(r#"{"beat":42,"viewed":true}"#.into()))
        .await
        .unwrap();
    let answer = next_event_frame(&mut ws, "beat", Duration::from_secs(8))
        .await
        .expect("the owner's beat must be answered");
    assert_eq!(answer["n"].as_u64(), Some(42));
}

#[tokio::test]
async fn an_unknown_text_frame_is_ignored_without_poisoning_the_socket() {
    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect the pty socket");
    let _ = next_event_frame(&mut ws, "connected", Duration::from_secs(8))
        .await
        .expect("the handshake");

    ws.send(Message::Text(
        r#"{"unknown_control":"must-not-reach-stdin"}"#.into(),
    ))
    .await
    .unwrap();
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(
        b"dux-after-unknown-control\n".to_vec().into(),
    ))
    .await
    .unwrap();

    let output =
        accumulate_until(&mut ws, "dux-after-unknown-control", Duration::from_secs(8)).await;
    let output = String::from_utf8_lossy(&output);
    assert!(output.contains("dux-after-unknown-control"));
    assert!(!output.contains("must-not-reach-stdin"));
}

/// Read the next Text frame that carries the given `event` value, or `None` if
/// none arrives inside `within`. Binary frames (the scrollback replay and live
/// PTY output) and pings are skipped, as is any Text frame of another kind.
///
/// Both halves of this helper are load-bearing for the tests below: finding a
/// frame proves a broadcast happened, and finding NONE inside a window is how a
/// refused resize is proven to have announced nothing.
async fn next_event_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    event: &str,
    within: Duration,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + within;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(t)))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            && v["event"].as_str() == Some(event)
        {
            return Some(v);
        }
    }
    None
}

/// Every socket attached to a PTY is told when that PTY's grid actually moves,
/// and a refused resize tells nobody anything.
///
/// ONE PTY HAS ONE AUTHORITATIVE GRID, the owner's, and every other attached
/// browser renders the same byte stream into its own differently sized xterm.
/// Before this the wire never told a non-owner the PTY's size at all, so a
/// viewer could not know that what it was rendering was wrapped and clamped
/// garbage. The `connected` handshake carries the grid at attach and this
/// event carries every change after it.
///
/// The refusal half matters just as much: a non-owner's plain resize applies
/// nothing, so announcing it would tell every viewer the grid had moved to a
/// size the child never took, and each of them would then heal itself towards a
/// lie.
#[tokio::test]
async fn an_applied_resize_tells_every_attached_socket_the_ptys_new_grid() {
    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");

    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect first pty socket");
    let hello_a = next_event_frame(&mut ws_a, "connected", Duration::from_secs(8))
        .await
        .expect("the connected handshake");
    assert!(
        hello_a["rows"].as_u64().is_some() && hello_a["cols"].as_u64().is_some(),
        "the handshake must carry the pty's grid; without it an arriving viewer \
         cannot tell whether it agrees with the child's geometry: {hello_a}"
    );

    // A claims the unowned pty by sizing it. B attaches as a watcher.
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect second pty socket");
    let _ = next_event_frame(&mut ws_b, "connected", Duration::from_secs(8))
        .await
        .expect("the second socket's connected handshake");

    // The owner resizes. The WATCHER must hear about it: this is the frame that
    // lets it heal its grid to the pty's true size.
    ws_a.send(Message::Text(r#"{"rows":40,"cols":120}"#.into()))
        .await
        .unwrap();
    let size_b = next_event_frame(&mut ws_b, "size", Duration::from_secs(8))
        .await
        .expect("a granted resize must be announced to the other attached socket");
    assert_eq!(size_b["rows"].as_u64(), Some(40));
    assert_eq!(size_b["cols"].as_u64(), Some(120));

    // The announcement goes to EVERY socket attached to the pty, the resizer
    // included (its grid already agrees, so it costs it nothing, and one rule
    // for all attached sockets is simpler than an exception). Drain A up to the
    // change it just made, so the refusal assertion below is reading an empty
    // queue rather than A's own backlog.
    loop {
        let own = next_event_frame(&mut ws_a, "size", Duration::from_secs(8))
            .await
            .expect("the resizing socket hears its own applied grid too");
        if own["rows"].as_u64() == Some(40) {
            break;
        }
    }

    // A watcher's PLAIN resize is refused whole, so it must announce nothing.
    ws_b.send(Message::Text(r#"{"rows":10,"cols":30}"#.into()))
        .await
        .unwrap();
    let refused = next_event_frame(&mut ws_a, "size", Duration::from_secs(2)).await;
    assert!(
        refused.is_none(),
        "a REFUSED resize changed nothing and must announce nothing; the owner \
         was told the grid moved to {refused:?}, which the child never took"
    );

    // A fresh arrival's handshake reports the size the owner actually applied,
    // read off the live PTY rather than remembered from a frame. The resize
    // crosses the engine actor's queue, so this polls rather than assuming the
    // child has been resized by the time the assertion runs.
    let mut seen = serde_json::Value::Null;
    for _ in 0..10 {
        let (mut ws_c, _) = tokio_tungstenite::connect_async(&url)
            .await
            .expect("connect a fresh pty socket");
        seen = next_event_frame(&mut ws_c, "connected", Duration::from_secs(8))
            .await
            .expect("the fresh arrival's connected handshake");
        let _ = ws_c.close(None).await;
        if seen["rows"].as_u64() == Some(40) && seen["cols"].as_u64() == Some(120) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(
        (seen["rows"].as_u64(), seen["cols"].as_u64()),
        (Some(40), Some(120)),
        "the handshake grid must be the LIVE pty's, or a viewer starts out \
         believing it agrees with a geometry the child left behind"
    );
}

/// A resize frame naming a grid no terminal can have (empty, or tens of
/// gigabytes of cells) is refused whole and silently: it applies nothing,
/// announces nothing and claims nothing, take-over or not.
#[tokio::test]
async fn a_resize_to_a_degenerate_or_absurd_grid_is_refused_whole() {
    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");
    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect first pty socket");
    let _ = next_event_frame(&mut ws_a, "connected", Duration::from_secs(8))
        .await
        .expect("the first handshake");

    ws_a.send(Message::Text(r#"{"rows":0,"cols":0}"#.into()))
        .await
        .unwrap();
    ws_a.send(Message::Text(
        r#"{"rows":65535,"cols":65535,"takeover":true}"#.into(),
    ))
    .await
    .unwrap();
    let refused = next_event_frame(&mut ws_a, "size", Duration::from_secs(2)).await;
    assert!(
        refused.is_none(),
        "an out-of-bounds resize was applied: {refused:?}"
    );

    // Neither frame claimed the pty, so a second connection's PLAIN resize is
    // still the one that sizes it.
    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect second pty socket");
    let _ = next_event_frame(&mut ws_b, "connected", Duration::from_secs(8))
        .await
        .expect("the second handshake");
    ws_b.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    let size = next_event_frame(&mut ws_a, "size", Duration::from_secs(8))
        .await
        .expect("the unowned pty takes the second connection's plain resize");
    assert_eq!(
        (size["rows"].as_u64(), size["cols"].as_u64()),
        (Some(24), Some(80))
    );
}

#[tokio::test]
async fn a_grid_change_is_forwarded_only_to_sockets_for_that_pty() {
    let (addr, _tmp) = boot().await;
    let terminal_id = create_terminal_via_rest(addr, "s1").await;
    let (mut first, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
            .await
            .expect("connect first pty socket");
    let (mut second, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s1/terminals/{terminal_id}/pty"
    ))
    .await
    .expect("connect companion terminal pty socket");
    let _ = next_event_frame(&mut first, "connected", Duration::from_secs(8))
        .await
        .expect("first handshake");
    let _ = next_event_frame(&mut second, "connected", Duration::from_secs(8))
        .await
        .expect("second handshake");

    first
        .send(Message::Text(r#"{"rows":37,"cols":111}"#.into()))
        .await
        .unwrap();
    let size = next_event_frame(&mut first, "size", Duration::from_secs(8))
        .await
        .expect("the resized pty must receive its grid change");
    assert_eq!(size["rows"].as_u64(), Some(37));
    assert_eq!(size["cols"].as_u64(), Some(111));
    assert!(
        next_event_frame(&mut second, "size", Duration::from_secs(2))
            .await
            .is_none(),
        "a socket for another pty must not receive the grid change"
    );
}

/// The owner leaving is BROADCAST, so a watcher's card stops naming a browser
/// tab that closed.
///
/// Ownership no longer follows focus, so nothing else corrects a departed owner:
/// before this, the next device to attach or alt-tab silently stole the pty and
/// that theft was what cleared the stale card. With the theft gone, an
/// owner-cleared `pty.owner` is the only signal that the driver has left, and
/// without it "Active on another device" is a permanent lie. It carries an epoch,
/// strictly newer than the claim it retires, or the client's epoch ordering would
/// discard it as a stale duplicate.
#[tokio::test]
async fn an_owner_disconnecting_broadcasts_an_owner_cleared_pty_owner() {
    /// Drain events until a `pty.owner` for `s1` arrives, or give up.
    async fn next_pty_owner(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> Option<serde_json::Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Text(t)))) =
                tokio::time::timeout(Duration::from_millis(300), ws.next()).await
                && t.contains(r#""event":"pty.owner""#)
            {
                return Some(serde_json::from_str(&t).expect("pty.owner is JSON"));
            }
        }
        None
    }

    let (addr, _tmp) = boot().await;

    // A watcher on the events socket, subscribed to the coarse `sessions` topic
    // that carries `pty.owner`.
    let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .expect("connect the events socket");
    events
        .send(Message::Text(r#"{"subscribe":["sessions"]}"#.into()))
        .await
        .unwrap();

    // The driver attaches and claims the unowned pty with an ordinary resize.
    let url = format!("ws://{addr}/ws/sessions/s1/pty");
    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect the driving pty socket");
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();

    let claimed = next_pty_owner(&mut events)
        .await
        .expect("the claim must broadcast a pty.owner");
    assert_eq!(claimed["id"].as_str(), Some("s1-slot"));
    let claim_owner = claimed["owner"]
        .as_str()
        .expect("a claim names its owner")
        .to_string();
    let claim_epoch = claimed["epoch"].as_u64().expect("a claim carries an epoch");

    // The driver goes away. Its ownership is released, and that release is
    // announced.
    ws_a.close(None).await.unwrap();

    let cleared = next_pty_owner(&mut events)
        .await
        .expect("the owner's disconnect must broadcast an owner-cleared pty.owner");
    assert_eq!(cleared["id"].as_str(), Some("s1-slot"));
    assert!(
        cleared.get("owner").is_none() || cleared["owner"].is_null(),
        "an owner-cleared event names nobody, so every client reads it as 'not \
         me'; got {cleared}"
    );
    assert!(
        cleared["epoch"].as_u64().expect("an epoch") > claim_epoch,
        "the cleared event must be strictly newer than the claim it retires \
         (owner was {claim_owner})"
    );
}

/// The `connected` handshake tells an arriving client whether it is joining as
/// the driver or as a watcher.
///
/// The frame exists so a foregrounded arrival can learn it is not the driver. A
/// plain claim is refused SILENTLY, so nothing else would correct its optimistic
/// "I must be the owner" guess: it would render typing surfaces over a pty whose
/// every keystroke the server drops, and no take-over card would ever appear. The
/// first connection must see `owner: null` (nobody driving), and a second one
/// arriving after that first connection has claimed must see the first
/// connection's id.
#[tokio::test]
async fn the_connected_handshake_names_the_ptys_current_owner() {
    /// The first Text frame on a PTY socket is the `connected` handshake; the
    /// Binary frames around it are the scrollback replay and live output.
    async fn first_text(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Text(t)))) =
                tokio::time::timeout(Duration::from_millis(300), ws.next()).await
            {
                return serde_json::from_str(&t).expect("the connected frame is JSON");
            }
        }
        panic!("no connected frame arrived");
    }

    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");

    // A watcher on the events socket, to capture the epoch the claim's own
    // `pty.owner` broadcast carries. The handshake's `owner_epoch` must be read
    // from the SAME counter in the same lock acquisition as the owner, so the
    // two values must agree.
    let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .expect("connect the events socket");
    events
        .send(Message::Text(r#"{"subscribe":["sessions"]}"#.into()))
        .await
        .unwrap();

    let (mut ws_a, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect first pty socket");
    let hello_a = first_text(&mut ws_a).await;
    assert_eq!(
        hello_a["owner"],
        serde_json::Value::Null,
        "the first arrival joins an unowned pty, and the key must be PRESENT and \
         null rather than absent, or it cannot be told from an older server"
    );
    let epoch_a = hello_a["owner_epoch"].as_u64().expect(
        "the handshake must stamp its owner snapshot with the ownership epoch, \
         or a client cannot order it against the pty.owner broadcasts on the \
         other socket",
    );
    let conn_a = hello_a["id"].as_str().expect("a connection id").to_string();

    // A claims the unowned pty with an ordinary resize (this is the one case a
    // plain resize still claims).
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws_a.send(Message::Binary(b"dux-hello-owner-marker\n".to_vec().into()))
        .await
        .unwrap();
    let _ = accumulate_until(&mut ws_a, "dux-hello-owner-marker", Duration::from_secs(8)).await;

    // The claim's own `pty.owner` broadcast, and the epoch it was stamped with.
    let claim_epoch = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let mut epoch = None;
        while tokio::time::Instant::now() < deadline && epoch.is_none() {
            if let Ok(Some(Ok(Message::Text(t)))) =
                tokio::time::timeout(Duration::from_millis(300), events.next()).await
                && t.contains(r#""event":"pty.owner""#)
            {
                let ev: serde_json::Value = serde_json::from_str(&t).expect("pty.owner is JSON");
                epoch = ev["epoch"].as_u64();
            }
        }
        epoch.expect("the claim must broadcast a pty.owner carrying an epoch")
    };

    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect second pty socket");
    let hello_b = first_text(&mut ws_b).await;
    assert_eq!(
        hello_b["owner"].as_str(),
        Some(conn_a.as_str()),
        "the second arrival must be told which connection is driving, or it \
         wedges itself as a phantom owner"
    );
    assert_eq!(
        hello_b["owner_epoch"].as_u64(),
        Some(claim_epoch),
        "the handshake's owner_epoch must equal the epoch of the claim it \
         reports, because both are read from the one counter under the owners \
         lock; a drift here means the snapshot was not taken atomically"
    );
    assert!(
        claim_epoch > epoch_a,
        "the claim must be strictly newer than the pre-claim handshake snapshot"
    );
}

/// A device drives a whole ROW. A terminal opened in an agent another
/// connection drives, which only a request told to go ahead over the driver
/// may do, is that connection's from its first handshake, so its creator
/// watches it; one opened in an agent nobody drives is claimed with the agent
/// by its creator's first resize.
#[tokio::test]
async fn a_terminal_belongs_to_whoever_drives_its_agents_row() {
    async fn owner_on_open(addr: SocketAddr, path: &str) -> (ClientWs, serde_json::Value) {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
            .await
            .expect("connect a pty socket");
        let hello = next_event_frame(&mut ws, "connected", Duration::from_secs(8))
            .await
            .expect("the connected handshake");
        (ws, hello)
    }
    async fn claim(ws: &mut ClientWs, marker: &str) {
        ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
            .await
            .unwrap();
        ws.send(Message::Binary(format!("{marker}\n").into_bytes().into()))
            .await
            .unwrap();
        let _ = accumulate_until(ws, marker, Duration::from_secs(8)).await;
    }

    // Driven: the agent's driver owns the new terminal from the start.
    let (addr, _tmp) = boot().await;
    let (mut agent, hello) = owner_on_open(addr, "/ws/sessions/s1/pty").await;
    let driver = hello["id"].as_str().expect("an id").to_string();
    claim(&mut agent, "dux-row-driven-marker").await;
    let terminal =
        create_terminal_at(addr, "/api/v1/sessions/s1/terminals?force_connected=true").await;
    let path = format!("/ws/sessions/s1/terminals/{terminal}/pty");
    let (_creator, hello) = owner_on_open(addr, &path).await;
    assert_eq!(
        hello["owner"].as_str(),
        Some(driver.as_str()),
        "the terminal joined the row its agent's driver holds"
    );

    // Undriven: the creator's own resize takes the terminal and the agent.
    let (addr, _tmp) = boot().await;
    let terminal = create_terminal_via_rest(addr, "s1").await;
    let page = "0123456789abcdef0123456789abcdef";
    let path = format!("/ws/sessions/s1/terminals/{terminal}/pty?page={page}");
    let (mut creator, hello) = owner_on_open(addr, &path).await;
    assert_eq!(hello["owner"], serde_json::Value::Null);
    let creator_id = hello["id"].as_str().expect("an id").to_string();
    // The resize alone, no stdin: a write claims too, and this is about the
    // resize. The applied grid coming back means the claim was granted.
    creator
        .send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    next_event_frame(&mut creator, "size", Duration::from_secs(8))
        .await
        .expect("the creator's resize applied");
    // The agent is not running, and a socket starts it only for the row's
    // driver, so the creator's page is the one that opens it.
    let agent_path = format!("/ws/sessions/s1/pty?page={page}");
    let (_agent, hello) = owner_on_open(addr, &agent_path).await;
    assert_eq!(
        hello["owner"].as_str(),
        Some(creator_id.as_str()),
        "the creator's claim took the agent with its terminal"
    );
}

/// A page is ONE driver of a row however many of its panes are open: the
/// agent's pane and the terminal docked under it name the same page, share a
/// driver id, and the second types into the row the first claimed. A second
/// page is a second driver and watches. The row is let go of only when the
/// page's last socket on it closes.
#[tokio::test]
async fn the_panes_of_one_page_drive_a_row_as_one_driver() {
    async fn open(addr: SocketAddr, path: &str) -> (ClientWs, serde_json::Value) {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
            .await
            .expect("connect a pty socket");
        let hello = next_event_frame(&mut ws, "connected", Duration::from_secs(8))
            .await
            .expect("the connected handshake");
        (ws, hello)
    }
    let page = "0123456789abcdef0123456789abcdef";
    let other = "fedcba9876543210fedcba9876543210";
    let (addr, _tmp) = boot().await;
    let terminal = create_terminal_via_rest(addr, "s1").await;
    let (mut agent, hello) = open(addr, &format!("/ws/sessions/s1/pty?page={page}")).await;
    let driver = hello["id"].as_str().expect("an id").to_string();
    agent
        .send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    next_event_frame(&mut agent, "size", Duration::from_secs(8))
        .await
        .expect("the agent pane claimed the row");

    let dock_path = format!("/ws/sessions/s1/terminals/{terminal}/pty");
    let (mut dock, hello) = open(addr, &format!("{dock_path}?page={page}")).await;
    assert_eq!(
        hello["id"].as_str(),
        Some(driver.as_str()),
        "one page, one driver"
    );
    assert_eq!(hello["owner"].as_str(), Some(driver.as_str()));
    dock.send(Message::Binary(b"echo dux-seat-marker\n".to_vec().into()))
        .await
        .unwrap();
    let echoed = accumulate_until(&mut dock, "dux-seat-marker", Duration::from_secs(8)).await;
    assert!(
        String::from_utf8_lossy(&echoed).contains("dux-seat-marker"),
        "the docked terminal types into the row its page drives"
    );

    let (_watcher, hello) = open(addr, &format!("{dock_path}?page={other}")).await;
    assert_ne!(hello["id"].as_str(), Some(driver.as_str()));
    assert_eq!(
        hello["owner"].as_str(),
        Some(driver.as_str()),
        "a second page watches"
    );

    drop(agent);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_again, hello) = open(addr, &format!("{dock_path}?page={other}")).await;
    assert_eq!(
        hello["owner"].as_str(),
        Some(driver.as_str()),
        "the page still drives the row through its open terminal"
    );
}

/// The `connected` handshake also names the owner's DEVICE: the `User-Agent`
/// the owning connection presented at its upgrade, recorded at claim time and
/// read under the same owners-lock acquisition as `owner` and `owner_epoch`.
///
/// This is the frame's answer to the mere-attach case: a watcher that simply
/// opens the pane hears no `pty.owner` broadcast (attaching never steals and a
/// refused claim emits nothing), so without this key its take-over card can
/// only say "Active on another device" instead of naming the driving device.
/// An unowned pty omits the key, so the pre-claim shape stays byte-identical
/// to what an older client already parses.
#[tokio::test]
async fn the_connected_handshake_names_the_owners_device() {
    /// The first Text frame on a PTY socket is the `connected` handshake; the
    /// Binary frames around it are the scrollback replay and live output.
    async fn first_text(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Text(t)))) =
                tokio::time::timeout(Duration::from_millis(300), ws.next()).await
            {
                return serde_json::from_str(&t).expect("the connected frame is JSON");
            }
        }
        panic!("no connected frame arrived");
    }

    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let (addr, _tmp) = boot().await;
    let url = format!("ws://{addr}/ws/sessions/s1/pty");

    // The driver connects with a `User-Agent`, as every real browser does.
    let mut request = url.clone().into_client_request().expect("a client request");
    request.headers_mut().insert(
        axum::http::header::USER_AGENT,
        "Test Driver UA".parse().expect("a header value"),
    );
    let (mut ws_a, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("connect the driving pty socket");
    let hello_a = first_text(&mut ws_a).await;
    assert!(
        hello_a.get("owner_device").is_none(),
        "an unowned pty has no device to name, and the key is omitted; got {hello_a}"
    );

    // A claims the unowned pty, then proves the claim was processed by echoing
    // a marker through the pty (frames on one socket are handled in order).
    ws_a.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws_a.send(Message::Binary(b"dux-device-marker\n".to_vec().into()))
        .await
        .unwrap();
    let _ = accumulate_until(&mut ws_a, "dux-device-marker", Duration::from_secs(8)).await;

    // A second, plain arrival must be told the driver's device on its handshake,
    // with no pty.owner broadcast involved anywhere on its path.
    let (mut ws_b, _) = tokio_tungstenite::connect_async(&url)
        .await
        .expect("connect second pty socket");
    let hello_b = first_text(&mut ws_b).await;
    assert_eq!(
        hello_b["owner"].as_str(),
        hello_a["id"].as_str(),
        "the second arrival joins the pty the first connection drives"
    );
    assert_eq!(
        hello_b["owner_device"].as_str(),
        Some("Test Driver UA"),
        "the handshake must name the owner's device, or a watcher that merely \
         attached can only title its card 'Active on another device'"
    );
}

/// One byte past the 16 MiB message cap dux is expected to configure, written
/// as a LITERAL and deliberately NOT derived from
/// `dux_web::server::MAX_WS_MESSAGE_SIZE`.
///
/// Deriving it is what made the cap tests self-referential: a payload sized
/// `MAX_WS_MESSAGE_SIZE + 1` grows with the constant, so raising the constant
/// raised the payload too and the socket refused it at the new value just as
/// happily. Both tests stayed green through a measured 64 MiB mutation. A fixed
/// size cannot do that: raise the constant and this payload becomes an ordinary
/// under-cap message that the server accepts and `cat` echoes back.
///
/// The pair is completed by `the_configured_message_cap_is_16_mib`, which pins
/// the constant itself, so a drift between the literal here and the value in
/// `server.rs` fails loudly rather than silently making these tests vacuous.
const OVER_MESSAGE_CAP_BYTES: usize = 16 * 1024 * 1024 + 1;

/// The configured cap is the 16 MiB that `OVER_MESSAGE_CAP_BYTES` is one byte
/// past. Keep the two in step: if the cap is ever deliberately changed, this
/// assertion is the one that must be updated, and updating it forces a look at
/// the literal the refusal tests send.
#[test]
fn the_configured_message_cap_is_16_mib() {
    assert_eq!(
        dux_web::server::MAX_WS_MESSAGE_SIZE,
        16 * 1024 * 1024,
        "MAX_WS_MESSAGE_SIZE moved; the fixed over-cap payload the refusal tests \
         send is no longer over the cap"
    );
    assert_eq!(
        OVER_MESSAGE_CAP_BYTES,
        dux_web::server::MAX_WS_MESSAGE_SIZE + 1
    );
}

/// A single frame past the message cap is refused by the socket, not delivered.
///
/// Be precise about what this pins and what it does NOT. The cap is 16 MiB,
/// which is exactly tungstenite's DEFAULT `max_frame_size`, so an unfragmented
/// frame this large is refused by the frame cap dux never configures, and this
/// test keeps passing with dux's own `.max_message_size(..)` calls deleted or
/// raised. It was measured: raising every socket to 64 MiB leaves this test
/// green and an identical trace, and that stays true now the payload is a fixed
/// size, because the frame cap is unmoved at 16 MiB either way. So it proves the
/// end-to-end refusal is real (an over-cap frame never reaches the PTY and the
/// socket ends rather than quietly ignoring it), and nothing about dux's
/// constant.
///
/// `a_fragmented_message_past_the_message_cap_is_refused` is the one that pins
/// the configured number, and it can only do so because its payload is the fixed
/// `OVER_MESSAGE_CAP_BYTES`; keep them together.
///
/// The provider override in `boot` is `cat`, which echoes whatever reaches the
/// PTY, so the assertion is direct: the marker inside the oversized frame must
/// NEVER come back.
#[tokio::test]
async fn an_oversized_frame_is_refused_and_never_reaches_the_pty() {
    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");

    // Claim ownership first, so a dropped write could only be the size cap and
    // not the non-owner rule.
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();

    // One byte over the cap, STARTING with the marker so an echo shows up in the
    // first bytes `cat` sends back rather than after 16 MiB have travelled: on a
    // slow machine a trailing marker might not arrive inside the deadline, and
    // an accepted payload would look like a refused one.
    let marker = b"dux-oversize-marker\n";
    let mut payload = marker.to_vec();
    payload.resize(OVER_MESSAGE_CAP_BYTES, b'x');
    assert_eq!(payload.len(), OVER_MESSAGE_CAP_BYTES);
    // The send itself may fail if the server has already torn the socket down,
    // which is just as good an answer as a later close.
    let _ = ws.send(Message::Binary(payload.into())).await;

    let mut acc = Vec::new();
    let mut ended = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => acc.extend_from_slice(&b),
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                ended = true;
                break;
            }
            _ => {}
        }
        // As in the fragmented sibling: the marker leads the payload, so an
        // accepted frame is visible immediately and there is nothing to gain by
        // reading the rest of it.
        if String::from_utf8_lossy(&acc).contains("dux-oversize-marker") {
            break;
        }
    }

    assert!(
        !String::from_utf8_lossy(&acc).contains("dux-oversize-marker"),
        "an over-cap frame was written to the PTY and echoed back"
    );
    assert!(
        ended,
        "the socket stayed open after an over-cap frame; the cap must refuse it, \
         not ignore it"
    );
}

/// A FRAGMENTED message past `MAX_WS_MESSAGE_SIZE` is refused, which is what
/// actually pins dux's configured cap.
///
/// The WebSocket protocol has two independent limits and dux only sets one of
/// them. `max_frame_size` bounds a single frame and dux leaves it at
/// tungstenite's 16 MiB default; `max_message_size` bounds the REASSEMBLED
/// message across a continuation chain, defaults to 64 MiB, and is the one dux
/// lowers to `MAX_WS_MESSAGE_SIZE`. Because the two numbers coincide at 16 MiB,
/// no single frame can tell them apart, which is how the sibling test above
/// stayed green through a 64 MiB mutation.
///
/// So this sends the payload as continuation frames of 4 MiB each. Every frame
/// is comfortably under the frame cap, and only the message cap can refuse the
/// total. The payload is the FIXED `OVER_MESSAGE_CAP_BYTES` and not
/// `MAX_WS_MESSAGE_SIZE + 1`: derived from the constant it grew with any
/// mutation and the test pinned nothing, which was measured, twice, at 64 MiB.
///
/// Mutation proof, both halves measured: raise `MAX_WS_MESSAGE_SIZE` and the now
/// under-cap message is accepted and echoes back off `cat`, failing on the
/// marker (and `the_configured_message_cap_is_16_mib` fails alongside it);
/// delete the `.max_message_size(..)` call from the agent PTY socket and the
/// 64 MiB default lets the same message through, failing the same way.
#[tokio::test]
async fn a_fragmented_message_past_the_message_cap_is_refused() {
    // One byte over the MESSAGE cap in total, chopped into fragments far below
    // the frame cap. The fragment size is fixed rather than "half the payload"
    // so every frame stays under the frame cap regardless of the total.
    //
    // The marker leads the payload rather than trailing it: it therefore rides
    // the FIRST fragment, so an accepted message starts echoing immediately
    // instead of after 16 MiB have travelled. A trailing marker made the failure
    // path take 8.4s against an 8s deadline under mutation, one slow machine away
    // from an accepted payload being scored as a refusal.
    const FRAGMENT: usize = 4 * 1024 * 1024;

    use tokio_tungstenite::tungstenite::protocol::frame::Frame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};

    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");

    // Claim ownership first, so a dropped write could only be the size cap and
    // not the non-owner rule.
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();

    let marker = b"dux-fragmented-oversize-marker\n";
    let mut payload = marker.to_vec();
    payload.resize(OVER_MESSAGE_CAP_BYTES, b'x');
    assert_eq!(payload.len(), OVER_MESSAGE_CAP_BYTES);

    // A Binary opener that is not final, then Continue frames with only the last
    // one final: one logical message assembled server-side, which is where
    // `max_message_size` is checked.
    let chunks: Vec<&[u8]> = payload.chunks(FRAGMENT).collect();
    let last = chunks.len() - 1;
    for (i, chunk) in chunks.iter().enumerate() {
        let opcode = if i == 0 {
            OpCode::Data(Data::Binary)
        } else {
            OpCode::Data(Data::Continue)
        };
        // A send may fail once the server has already torn the socket down,
        // which is just as good an answer as a later close.
        let _ = ws
            .send(Message::Frame(Frame::message(
                chunk.to_vec(),
                opcode,
                i == last,
            )))
            .await;
    }

    let mut acc = Vec::new();
    let mut ended = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => acc.extend_from_slice(&b),
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                ended = true;
                break;
            }
            _ => {}
        }
        // A leading marker means an accepted payload is identifiable from the
        // first bytes back, so stop rather than spending the whole deadline
        // reading 16 MiB of `x` to reach a conclusion already reached.
        if String::from_utf8_lossy(&acc).contains("dux-fragmented-oversize-marker") {
            break;
        }
    }

    assert!(
        !String::from_utf8_lossy(&acc).contains("dux-fragmented-oversize-marker"),
        "a fragmented message past MAX_WS_MESSAGE_SIZE reached the PTY and echoed \
         back; the configured message cap is not being applied"
    );
    assert!(
        ended,
        "the socket stayed open after an over-cap fragmented message; the cap must \
         refuse it, not ignore it"
    );
}

/// A Text frame `{"rows":R,"cols":C}` on a PTY socket is routed to resize, NOT
/// written to the PTY as stdin: the `cat` provider echoes stdin, so if the resize
/// JSON were mistakenly written it would echo back. We assert the resize JSON never
/// appears in the stream while a subsequent Binary marker still echoes, proving the
/// text frame was consumed as a resize and streaming survived it.
#[tokio::test]
async fn nested_pty_socket_resize_text_frame_is_not_stdin() {
    let (addr, _tmp) = boot().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");

    ws.send(Message::Text(r#"{"rows":40,"cols":120}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(
        b"dux-after-resize-marker\n".to_vec().into(),
    ))
    .await
    .unwrap();

    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains("dux-after-resize-marker") {
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&acc);
    assert!(
        text.contains("dux-after-resize-marker"),
        "streaming broke after a resize frame; got {} bytes",
        acc.len()
    );
    assert!(
        !text.contains("\"rows\":40"),
        "the resize JSON was echoed as stdin. It was not routed to resize: {text}"
    );
}

/// The nested terminal PTY socket enforces that `:tid` belongs to `:id`: a terminal
/// created under `s1` streams on the `s1` path but is REJECTED (no upgrade) on the
/// `s2` path, even though `s2` is itself a valid session.
#[tokio::test]
async fn nested_terminal_pty_socket_enforces_session_ownership() {
    let (addr, _tmp) = boot_two_sessions().await;
    let terminal_id = create_terminal_via_rest(addr, "s1").await;

    // The matching session path attaches and streams (the `cat` terminal echoes).
    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s1/terminals/{terminal_id}/pty"
    ))
    .await
    .expect("connect terminal pty on the owning session");
    // Claim ownership first so this connection's stdin is forwarded (non-owner
    // stdin is dropped under the per-PTY active-owner model).
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(
        b"dux-owned-terminal-marker\n".to_vec().into(),
    ))
    .await
    .unwrap();
    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains("dux-owned-terminal-marker") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&acc).contains("dux-owned-terminal-marker"),
        "owning-session terminal socket did not stream; got {} bytes",
        acc.len()
    );

    // The WRONG session path is rejected before upgrade (404 → connect error),
    // even though s2 is a real session: the terminal belongs to s1.
    let foreign = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s2/terminals/{terminal_id}/pty"
    ))
    .await;
    assert!(
        foreign.is_err(),
        "a terminal must not be attachable through a different session's path"
    );

    let unknown = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s1/terminals/does-not-exist/pty"
    ))
    .await;
    assert!(unknown.is_err(), "an unknown terminal id must be rejected");
}

/// The nested agent PTY socket rejects (no upgrade) an unknown session id.
#[tokio::test]
async fn nested_agent_pty_socket_rejects_unknown_session() {
    let (addr, _tmp) = boot().await;
    let result =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/does-not-exist/pty"))
            .await;
    assert!(
        result.is_err(),
        "an unknown session must not yield a PTY socket upgrade"
    );
}

/// The companion-terminal REST verbs create and delete a terminal: `POST` returns
/// 201 with the new id (which then appears in the spine), `DELETE` returns 202 and
/// the terminal leaves the spine, and `DELETE` of an unknown terminal is 404.
#[tokio::test]
async fn terminal_rest_create_and_delete() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let terminal_id = create_terminal_via_rest(addr, "s1").await;
    // The flat terminals read answers from the engine as it is now, so it
    // already lists the terminal its create just answered for.
    let listed: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/terminals"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = listed
        .as_array()
        .expect("an array")
        .iter()
        .find(|t| t["id"] == terminal_id.as_str())
        .unwrap_or_else(|| panic!("{terminal_id} is not listed: {listed}"));
    assert_eq!(
        entry["owner"],
        serde_json::json!({ "kind": "session", "session_id": "s1" })
    );
    assert!(
        wait_for_workspace(addr, |spine| spine_has_terminal(spine, &terminal_id)).await,
        "spine never contained the REST-created terminal {terminal_id}"
    );

    let missing = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/terminals/does-not-exist"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404, "unknown terminal → 404");

    let missing_session = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/nope/terminals/{terminal_id}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_session.status().as_u16(),
        404,
        "unknown session → 404"
    );

    let deleted = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/terminals/{terminal_id}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        deleted.status().as_u16(),
        202,
        "delete → 202 while the shell exits"
    );
    assert!(
        wait_for_workspace(addr, |spine| !spine_has_terminal(spine, &terminal_id)).await,
        "spine still contained terminal {terminal_id} after delete"
    );

    let bad_create = client
        .post(format!("http://{addr}/api/v1/sessions/nope/terminals"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_create.status().as_u16(),
        404,
        "create on unknown session → 404"
    );

    // Followed as operations, a create and a close each finish inside the call
    // and name the terminal.
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/terminals?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["kind"], "terminal.create");
    assert_eq!(record["state"], "succeeded");
    let terminal_id = record["created"][0].as_str().unwrap().to_string();
    assert!(
        wait_for_workspace(addr, |spine| spine_has_terminal(spine, &terminal_id)).await,
        "the record names the terminal it created"
    );
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/terminals/{terminal_id}?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["kind"], "terminal.close");
    assert_eq!(record["state"], "succeeded");
    assert_eq!(record["removed"], serde_json::json!([terminal_id]));
}

/// Create a project terminal on `project_id` over REST and return its id.
async fn create_project_terminal_via_rest(addr: SocketAddr, project_id: &str) -> String {
    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/projects/{project_id}/terminals"
        ))
        .send()
        .await
        .expect("send the request");
    assert_eq!(
        resp.status().as_u16(),
        201,
        "project terminal create should be 201"
    );
    assert!(
        resp.headers().contains_key("location"),
        "201 must carry a Location header"
    );
    let body: serde_json::Value = resp.json().await.expect("the response body is JSON");
    body["terminal_id"]
        .as_str()
        .expect("terminal_id in create response")
        .to_string()
}

/// The project-terminal REST verbs create and delete a project terminal: `POST`
/// returns 201 (+Location) with the new id (which then appears on the PROJECT in
/// the spine, never on a session), `DELETE` returns 202, and unknown ids 404.
#[tokio::test]
async fn project_terminal_rest_create_and_delete() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let terminal_id = create_project_terminal_via_rest(addr, "p1").await;
    assert!(
        wait_for_workspace(addr, |spine| spine_has_project_terminal(
            spine,
            &terminal_id
        ))
        .await,
        "spine's project never carried the REST-created project terminal {terminal_id}"
    );
    // The owner filter must not leak it onto a session.
    let spine: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/workspace"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !spine_has_terminal(&spine, &terminal_id),
        "a project terminal must never appear in a session's terminals"
    );

    let missing = client
        .delete(format!(
            "http://{addr}/api/v1/projects/p1/terminals/does-not-exist"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404, "unknown terminal → 404");

    let missing_project = client
        .delete(format!(
            "http://{addr}/api/v1/projects/nope/terminals/{terminal_id}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_project.status().as_u16(),
        404,
        "unknown project → 404"
    );

    let deleted = client
        .delete(format!(
            "http://{addr}/api/v1/projects/p1/terminals/{terminal_id}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        deleted.status().as_u16(),
        202,
        "delete → 202 while the shell exits"
    );
    assert!(
        wait_for_workspace(addr, |spine| !spine_has_project_terminal(
            spine,
            &terminal_id
        ))
        .await,
        "spine still carried project terminal {terminal_id} after delete"
    );

    let bad_create = client
        .post(format!("http://{addr}/api/v1/projects/nope/terminals"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_create.status().as_u16(),
        404,
        "create on unknown project → 404"
    );

    let resp = client
        .post(format!(
            "http://{addr}/api/v1/projects/p1/terminals?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["state"], "succeeded");
    let terminal_id = record["created"][0].as_str().unwrap().to_string();
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/projects/p1/terminals/{terminal_id}?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["state"], "succeeded");
    assert_eq!(record["removed"], serde_json::json!([terminal_id]));
}

/// Create a standalone terminal over REST and return its id. No owner id,
/// because there is no owner: this is the whole shape of the un-nested address.
async fn create_standalone_terminal_via_rest(addr: SocketAddr) -> String {
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/terminals"))
        .send()
        .await
        .expect("send the request");
    assert_eq!(
        resp.status().as_u16(),
        201,
        "standalone terminal create should be 201"
    );
    assert!(
        resp.headers().contains_key("location"),
        "201 must carry a Location header"
    );
    let body: serde_json::Value = resp.json().await.expect("the response body is JSON");
    body["terminal_id"]
        .as_str()
        .expect("terminal_id in create response")
        .to_string()
}

/// Whether the spine's flat `terminals` collection carries `terminal_id` tagged
/// as owned by nothing.
fn spine_has_standalone_terminal(spine: &serde_json::Value, terminal_id: &str) -> bool {
    spine_terminal_has_owner_kind(spine, terminal_id, "standalone")
}

/// The journey: a user opens a terminal that belongs to nothing, works in it,
/// and closes it, all through addresses that name no owner. It reaches the
/// browser as part of the one flat collection, tagged `standalone` and carrying
/// the directory it opened in.
#[tokio::test]
async fn a_standalone_terminal_opens_streams_and_closes_at_un_nested_addresses() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let tid = create_standalone_terminal_via_rest(addr).await;

    // It arrives in the ONE flat collection, tagged as owned by nothing, and
    // carrying the `~`-shortened directory its row names it by.
    assert!(
        wait_for_workspace(addr, |spine| {
            spine_has_standalone_terminal(spine, &tid)
                && spine["terminals"].as_array().is_some_and(|ts| {
                    ts.iter().any(|t| {
                        t["id"].as_str() == Some(tid.as_str())
                            && t["owner"]["cwd_label"]
                                .as_str()
                                .is_some_and(|l| !l.is_empty())
                    })
                })
        })
        .await,
        "a standalone terminal must reach the browser tagged, with its directory"
    );

    // Its own websocket, un-nested, streams its bytes.
    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/terminals/{tid}/pty"))
            .await
            .expect("connect the standalone terminal pty");
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(b"dux-standalone-marker\n".to_vec().into()))
        .await
        .unwrap();
    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains("dux-standalone-marker") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&acc).contains("dux-standalone-marker"),
        "the standalone terminal socket did not stream; got {} bytes",
        acc.len()
    );
    let _ = ws.close(None).await;

    // And it closes at its own un-nested address.
    let del = client
        .delete(format!("http://{addr}/api/v1/terminals/{tid}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        del.status().as_u16(),
        202,
        "standalone delete should be 202 while the shell exits"
    );
    assert!(
        wait_for_workspace(addr, |spine| !spine_has_standalone_terminal(spine, &tid)).await,
        "the deleted standalone terminal must leave the spine"
    );

    let resp = client
        .post(format!("http://{addr}/api/v1/terminals?operation=1"))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["state"], "succeeded");
    let tid = record["created"][0].as_str().unwrap().to_string();
    let resp = client
        .delete(format!("http://{addr}/api/v1/terminals/{tid}?operation=1"))
        .send()
        .await
        .unwrap();
    let record = operation_outcome(addr, &followed(resp).await).await;
    assert_eq!(record["state"], "succeeded");
    assert_eq!(record["removed"], serde_json::json!([tid]));
}

/// The un-nested address is not a back door. An OWNED terminal is a 404 there,
/// on both verbs and on the socket, and a standalone terminal is a 404 on both
/// nested addresses, so the existing cross-owner rejections still refuse with a
/// third kind in play.
#[tokio::test]
async fn the_un_nested_terminal_address_refuses_owned_terminals_and_vice_versa() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let session_tid = create_terminal_via_rest(addr, "s1").await;
    let project_tid = create_project_terminal_via_rest(addr, "p1").await;
    let standalone_tid = create_standalone_terminal_via_rest(addr).await;

    for owned in [&session_tid, &project_tid] {
        let resp = client
            .delete(format!("http://{addr}/api/v1/terminals/{owned}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status().as_u16(),
            404,
            "an owned terminal must 404 on the un-nested delete"
        );
        assert!(
            tokio_tungstenite::connect_async(format!("ws://{addr}/ws/terminals/{owned}/pty"))
                .await
                .is_err(),
            "an owned terminal must not attach at the un-nested socket"
        );
    }

    let via_session = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/terminals/{standalone_tid}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        via_session.status().as_u16(),
        404,
        "a standalone terminal must 404 on the session route"
    );
    let via_project = client
        .delete(format!(
            "http://{addr}/api/v1/projects/p1/terminals/{standalone_tid}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        via_project.status().as_u16(),
        404,
        "a standalone terminal must 404 on the project route"
    );
    assert!(
        tokio_tungstenite::connect_async(format!(
            "ws://{addr}/ws/sessions/s1/terminals/{standalone_tid}/pty"
        ))
        .await
        .is_err(),
        "a standalone terminal must not attach through a session path"
    );

    assert!(
        wait_for_workspace(addr, |spine| {
            spine_has_terminal(spine, &session_tid)
                && spine_has_project_terminal(spine, &project_tid)
                && spine_has_standalone_terminal(spine, &standalone_tid)
        })
        .await,
        "the cross-owner 404s must not delete anything"
    );
}

/// Ownership is enforced per VARIANT, both directions: a project terminal is a
/// 404 on the session-nested route, and a session terminal is a 404 on the
/// project-nested route. A raw-id comparison across owner kinds would pass one
/// of these.
#[tokio::test]
async fn terminal_delete_routes_404_across_owner_kinds() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let session_tid = create_terminal_via_rest(addr, "s1").await;
    let project_tid = create_project_terminal_via_rest(addr, "p1").await;

    let cross1 = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/terminals/{project_tid}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        cross1.status().as_u16(),
        404,
        "a project terminal must 404 on the session route"
    );

    let cross2 = client
        .delete(format!(
            "http://{addr}/api/v1/projects/p1/terminals/{session_tid}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        cross2.status().as_u16(),
        404,
        "a session terminal must 404 on the project route"
    );

    assert!(
        wait_for_workspace(addr, |spine| {
            spine_has_terminal(spine, &session_tid)
                && spine_has_project_terminal(spine, &project_tid)
        })
        .await,
        "cross-owner 404s must not delete either terminal"
    );
}

/// The project-nested terminal PTY socket streams the project terminal's bytes
/// and enforces per-variant ownership: a session terminal is rejected on the
/// project path, a project terminal is rejected on the session path, and an
/// unknown project is rejected outright.
#[tokio::test]
async fn nested_project_terminal_pty_socket_enforces_project_ownership() {
    let (addr, _tmp) = boot().await;
    let project_tid = create_project_terminal_via_rest(addr, "p1").await;
    let session_tid = create_terminal_via_rest(addr, "s1").await;

    // The matching project path attaches and streams (the `cat` terminal echoes).
    let (mut ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/projects/p1/terminals/{project_tid}/pty"
    ))
    .await
    .expect("connect project terminal pty on the owning project");
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(
        b"dux-project-terminal-marker\n".to_vec().into(),
    ))
    .await
    .unwrap();
    let mut acc = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(300), ws.next()).await {
            if let Message::Binary(b) = m {
                acc.extend_from_slice(&b);
            }
            if String::from_utf8_lossy(&acc).contains("dux-project-terminal-marker") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&acc).contains("dux-project-terminal-marker"),
        "owning-project terminal socket did not stream; got {} bytes",
        acc.len()
    );

    let cross = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/projects/p1/terminals/{session_tid}/pty"
    ))
    .await;
    assert!(
        cross.is_err(),
        "a session terminal must not attach through a project path"
    );

    let cross_back = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s1/terminals/{project_tid}/pty"
    ))
    .await;
    assert!(
        cross_back.is_err(),
        "a project terminal must not attach through a session path"
    );

    let unknown = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/projects/nope/terminals/{project_tid}/pty"
    ))
    .await;
    assert!(unknown.is_err(), "an unknown project must be rejected");
}

/// Tearing an agent's PTY down server-side (here via `POST .../kill`, which
/// hard-drops the provider) while a client is still attached to its PTY socket
/// must proactively close that socket instead of leaving it dangling until the
/// client disconnects on its own. Before the `pty_forwarder` completion arm was
/// added to `handle_pty_socket`'s `select!` loop, the forwarder task ending
/// (because the PTY was torn down) was invisible to the loop, so the socket
/// (and its connection-cap permit/guard) would linger. The kill path drops the
/// `PtyClient` immediately (hard SIGKILL), so the forwarder ends deterministically.
#[tokio::test]
async fn tearing_down_agent_pty_closes_its_attached_socket() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    // Connecting subscribes + launches the `cat` provider, so after this the
    // agent has a live PTY the kill can tear down.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/pty"))
        .await
        .expect("connect agent pty socket");
    // Claim ownership and echo a marker so we know the PTY is fully up before
    // we kill it (avoids racing the launch).
    ws.send(Message::Text(r#"{"rows":24,"cols":80}"#.into()))
        .await
        .unwrap();
    ws.send(Message::Binary(b"dux-kill-marker\n".to_vec().into()))
        .await
        .unwrap();
    let up_deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut acc = Vec::new();
    while tokio::time::Instant::now() < up_deadline {
        if let Ok(Some(Ok(Message::Binary(b)))) =
            tokio::time::timeout(Duration::from_millis(300), ws.next()).await
        {
            acc.extend_from_slice(&b);
            if String::from_utf8_lossy(&acc).contains("dux-kill-marker") {
                break;
            }
        }
    }
    assert!(
        String::from_utf8_lossy(&acc).contains("dux-kill-marker"),
        "agent PTY never came up"
    );

    // Going ahead over the socket attached to it.
    let killed = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/kill?force_connected=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        killed.status().as_u16(),
        202,
        "kill → 202 with the record of the stop still running"
    );

    // The socket must close on its own (Close frame or stream end) well within
    // the liveness-ping window, not merely go quiet.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut closed = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) =
            tokio::time::timeout(Duration::from_millis(300), ws.next()).await
        {
            closed = true;
            break;
        }
    }
    assert!(
        closed,
        "pty socket for a torn-down agent was not proactively closed"
    );
}

/// The session-nested git and file routes reach their handlers over real HTTP (a
/// stage against an unknown session 404s), and the old body-keyed `/api/v1/git/*` /
/// `/api/v1/file/*` paths no longer reach the handler (they fall through to the
/// fallback's 404 `unknown` / `route` envelope, never a handler's answer).
#[tokio::test]
async fn rest_nested_git_and_file_routes_resolve() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let git = client
        .post(format!("http://{addr}/api/v1/sessions/nope/git/stage"))
        .json(&serde_json::json!({"path":"a.txt"}))
        .send()
        .await
        .unwrap();
    assert_eq!(git.status().as_u16(), 404, "/api/v1/sessions/:id/git/stage");

    let file = client
        .post(format!("http://{addr}/api/v1/sessions/nope/files/read"))
        .json(&serde_json::json!({"path":"a.txt"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        file.status().as_u16(),
        404,
        "/api/v1/sessions/:id/files/read"
    );

    // The retired body-keyed paths no longer reach a handler.
    for (path, label) in [
        (
            "/api/v1/git/stage",
            "the old body-keyed /api/v1/git/* path must be gone",
        ),
        (
            "/api/v1/file/read",
            "the old body-keyed /api/v1/file/* path must be gone",
        ),
    ] {
        let resp = client
            .post(format!("http://{addr}{path}"))
            .json(&serde_json::json!({"session_id":"nope","path":"a.txt"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 404, "{label}");
        assert_eq!(
            resp.headers()
                .get(dux_core::answer::REASON_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("unknown"),
            "{label}"
        );
        assert_eq!(
            resp.headers()
                .get(dux_core::answer::SUBJECT_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some("route"),
            "{label}"
        );
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "unknown",
                "message": "That address is not one dux answers.",
            }),
            "{label}"
        );
    }
}

/// The thin programmability reads (`GET /api/v1/sessions/:id`, `/api/v1/sessions`,
/// `/api/v1/projects`) keep nesting each owner's terminals.
///
/// The flat, owner-tagged collection is a change to what the BROWSER receives on
/// `/api/v1/workspace`. These three endpoints are documented separately, as the
/// shapes a script or an integration reads, and they carried a `terminals` array
/// on the owner. Dropping it would take information away from every such
/// consumer with no way to get it back short of moving to the spine endpoint,
/// which is a different document with different invalidation.
#[tokio::test]
async fn thin_reads_still_nest_terminals_for_both_owner_kinds() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    // Before anything is spawned: an owner with no terminals carries an EMPTY
    // array, never a missing field, exactly as the nested shape always did.
    let empty: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        empty["terminals"].as_array().map(std::vec::Vec::len),
        Some(0),
        "an owner with no terminals must carry an empty array"
    );

    let session_tid = create_terminal_via_rest(addr, "s1").await;
    let project_tid = create_project_terminal_via_rest(addr, "p1").await;

    let one: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        one["terminals"].as_array().map(|a| a
            .iter()
            .filter_map(|t| t["id"].as_str())
            .collect::<Vec<_>>()),
        Some(vec![session_tid.as_str()]),
        "the per-session read must still nest that session's terminals"
    );
    // The session's own fields are untouched alongside it.
    assert_eq!(one["id"].as_str(), Some("s1"));
    assert_eq!(one["workspace"]["project_id"].as_str(), Some("p1"));

    let sessions: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let s1 = sessions
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["id"].as_str() == Some("s1")))
        .expect("s1 in the sessions list");
    assert_eq!(
        s1["terminals"].as_array().map(|a| a
            .iter()
            .filter_map(|t| t["id"].as_str())
            .collect::<Vec<_>>()),
        Some(vec![session_tid.as_str()]),
        "the sessions list must still nest each session's terminals"
    );
    let projects: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/projects"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let p1 = projects
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["id"].as_str() == Some("p1")))
        .expect("p1 in the projects list");
    assert_eq!(
        p1["terminals"].as_array().map(|a| a
            .iter()
            .filter_map(|t| t["id"].as_str())
            .collect::<Vec<_>>()),
        Some(vec![project_tid.as_str()]),
        "the projects list must still nest each project's own project terminals"
    );
    // The project's terminals are ITS OWN: the session terminal above belongs to
    // s1, not to p1, so it must not be folded in here.
    assert_eq!(
        p1["terminals"].as_array().map(std::vec::Vec::len),
        Some(1),
        "a project must not absorb its sessions' terminals"
    );
}

/// `GET /api/v1/build` is the probe a reconnecting tab uses to decide whether the
/// server it got back to is the one that served it.
///
/// What this pins is the property an obvious implementation gets wrong: the run
/// id is minted ONCE per process, so every read within one server run agrees. A
/// per-request uuid would tell two servers apart just as well, and would also
/// tell the SAME tab that the server changed on every single reconnect, hard
/// reloading it forever. Two separately booted routers here share one process on
/// purpose, which is exactly the "same server, reconnected" case.
///
/// It also answers with NO engine round-trip, which is why a client can ask right
/// after a reconnect while the engine is still coming up, and it forbids caching,
/// since a cached answer would be the tab telling itself what it already believes.
#[tokio::test]
async fn build_identity_is_stable_within_one_server_run_and_is_never_cached() {
    let (first_addr, _tmp_a) = boot().await;
    let (second_addr, _tmp_b) = boot().await;
    let client = reqwest::Client::new();

    let resp = client
        .get(format!("http://{first_addr}/api/v1/build"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "a cached build probe cannot notice that the server changed"
    );
    let first: serde_json::Value = resp.json().await.unwrap();

    // A second read, and a read from another router in the same process: both
    // must agree, or a reconnecting tab would reload on every blip.
    let again: serde_json::Value = client
        .get(format!("http://{first_addr}/api/v1/build"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let other: serde_json::Value = client
        .get(format!("http://{second_addr}/api/v1/build"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first, again, "two reads of one server run must agree");
    // The run is the process's; the instance is each database's own, and these
    // two routers keep two.
    for key in ["version", "process", "api"] {
        assert_eq!(
            first[key], other[key],
            "one process is one run, whatever is serving it"
        );
    }
    assert_ne!(first["instance"], other["instance"]);

    // The documented shape, exactly: three non-empty strings and the API's
    // version, which the command line checks.
    let mut keys: Vec<&str> = first
        .as_object()
        .expect("a JSON object")
        .keys()
        .map(std::string::String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["api", "instance", "process", "version"]);
    assert_ne!(first["process"].as_str().unwrap(), "");
    assert_ne!(first["version"].as_str().unwrap(), "");
    assert_eq!(first["api"], 1);
}

/// The exact key set of a terminal entry on the documented thin reads, and of
/// the session object it hangs off.
///
/// Every other assertion in this file checks ids and lengths, so a field
/// appearing or disappearing on a documented endpoint is invisible here until
/// somebody's script breaks. This key set is not a claim that the shape must
/// never change; it is what makes a change to it a decision taken in a diff.
const TERMINAL_KEYS: &[&str] = &[
    "created_at",
    "foreground_cmd",
    "has_output",
    "id",
    "label",
    "owner",
    "sort_order",
    "typing",
    "updated_at",
    "working",
];

/// Sorted key set of a JSON object, for comparison against the pins above.
fn keys_of(value: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .unwrap_or_else(|| panic!("expected a JSON object, got {value}"))
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

/// Assert `value` is a terminal entry with exactly the pinned key set. A
/// project or standalone terminal is a tab of a row of the agents list and
/// also carries that row, `row`, and the row's place there, `list_after`,
/// whenever it sits after an agent; an agent's own terminal carries neither.
fn assert_terminal_shape(value: &serde_json::Value, where_: &str) {
    let mut expected: Vec<&str> = TERMINAL_KEYS.to_vec();
    if value["owner"]["kind"] != "session" {
        expected.push("row");
        if value.get("list_after").is_some() {
            expected.push("list_after");
        }
        expected.sort_unstable();
        assert_eq!(
            keys_of(&value["row"]),
            vec!["id", "tab_count", "tab_index"],
            "the row of a terminal on {where_}"
        );
    }
    assert_eq!(
        keys_of(value),
        expected,
        "the terminal entry on {where_} does not carry the documented key set"
    );
    // The owner tag itself is part of the documented shape: an internally tagged
    // enum whose payload key names the owner kind.
    let owner_keys = keys_of(&value["owner"]);
    assert!(
        owner_keys == vec!["kind", "session_id"] || owner_keys == vec!["kind", "project_id"],
        "the owner tag on {where_} must be {{kind, session_id}} or {{kind, project_id}}, got {owner_keys:?}"
    );
}

/// `GET /api/v1/sessions/:id`, `GET /api/v1/sessions` and `GET /api/v1/projects`
/// all nest terminals, and all three serve the same terminal entry shape.
#[tokio::test]
async fn thin_reads_pin_the_exact_terminal_key_set() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let session_tid = create_terminal_via_rest(addr, "s1").await;
    let project_tid = create_project_terminal_via_rest(addr, "p1").await;

    let one: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = &one["terminals"][0];
    assert_eq!(entry["id"].as_str(), Some(session_tid.as_str()));
    assert_terminal_shape(entry, "GET /api/v1/sessions/:id");
    assert_eq!(entry["owner"]["kind"].as_str(), Some("session"));
    assert_eq!(entry["owner"]["session_id"].as_str(), Some("s1"));

    let sessions: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let s1 = sessions
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["id"].as_str() == Some("s1")))
        .expect("s1 in the sessions list");
    assert_terminal_shape(&s1["terminals"][0], "GET /api/v1/sessions");

    let projects: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/projects"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let p1 = projects
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["id"].as_str() == Some("p1")))
        .expect("p1 in the projects list");
    let project_entry = &p1["terminals"][0];
    assert_eq!(project_entry["id"].as_str(), Some(project_tid.as_str()));
    assert_terminal_shape(project_entry, "GET /api/v1/projects");
    assert_eq!(project_entry["owner"]["kind"].as_str(), Some("project"));
    assert_eq!(project_entry["owner"]["project_id"].as_str(), Some("p1"));
    // A new project terminal sits after the last agent in the list.
    assert_eq!(project_entry["list_after"].as_str(), Some("s1"));

    // The per-session read and the list must serve the SAME object for the same
    // terminal: they are two ways of asking one question, and a shape that drifts
    // between them is the bug this pins.
    assert_eq!(
        one["terminals"][0], s1["terminals"][0],
        "the per-session read and the sessions list must agree field for field"
    );
    // And the session object around it keeps its own key set, with `terminals`
    // present rather than merged away by the `flatten`.
    let session_keys = keys_of(&one);
    assert!(
        session_keys.contains(&"terminals".to_string()),
        "the nested terminals array must survive: {session_keys:?}"
    );
    assert!(session_keys.contains(&"id".to_string()));
    // The project id lives inside the tagged workspace now, not beside it.
    assert!(session_keys.contains(&"workspace".to_string()));
}

/// The idempotent replay of `POST /api/v1/sessions` serves the same nested shape
/// as the per-session read, terminal entries included, once the create its key
/// followed has made its agent.
///
/// The replay is taken AFTER the new session has acquired a terminal, which is
/// the only way to see a terminal entry on that path at all: a session is created
/// with none, so a replay issued immediately would assert against an empty array
/// and prove nothing about the entry shape.
#[tokio::test]
async fn session_create_and_its_replay_pin_the_same_terminal_key_set() {
    let (addr, _tmp) = boot_for_create_agent().await;
    let client = reqwest::Client::new();

    let created = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("idempotency-key", "shape-1")
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"shape"}))
        .send()
        .await
        .expect("create");
    let record = operation_outcome(addr, &followed(created).await).await;
    assert_eq!(record["state"], "succeeded", "{record}");
    let session_id = record["created"][0]
        .as_str()
        .expect("created id")
        .to_string();

    let terminal_id = create_terminal_via_rest(addr, &session_id).await;

    let replay = client
        .post(format!("http://{addr}/api/v1/sessions"))
        .header("idempotency-key", "shape-1")
        .json(&serde_json::json!({"kind":"new","project_id":"p1","name":"shape"}))
        .send()
        .await
        .expect("replay");
    assert_eq!(
        replay.status().as_u16(),
        200,
        "an idempotent replay returns 200, not a second 201"
    );
    let replay_body: serde_json::Value = replay.json().await.unwrap();
    assert_eq!(replay_body["id"].as_str(), Some(session_id.as_str()));
    let entry = &replay_body["terminals"][0];
    assert_eq!(entry["id"].as_str(), Some(terminal_id.as_str()));
    assert_terminal_shape(entry, "the POST /api/v1/sessions idempotent replay");
    assert_eq!(entry["owner"]["kind"].as_str(), Some("session"));
    assert_eq!(
        entry["owner"]["session_id"].as_str(),
        Some(session_id.as_str())
    );

    // A replay and a later GET of the same session agree field for field, which
    // is the promise the replay path makes in its own comment.
    let read: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/{session_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        keys_of(&read),
        keys_of(&replay_body),
        "the replay and the per-session read must serve the same session key set"
    );
    assert_terminal_shape(
        &read["terminals"][0],
        "GET /api/v1/sessions/:id after create",
    );
}
