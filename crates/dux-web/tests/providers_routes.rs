//! Integration tests for `GET /api/v1/providers` and `PUT /api/v1/providers`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use dux_core::config::{DuxPaths, ProjectConfig, ProviderCommandConfig};
use dux_core::model::{
    AgentSession, AgentTab, AgentWorkspace, BranchProvenance, ManagedWorkspace, ProviderKind,
    SessionStatus,
};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::spawn_test_engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use tower::ServiceExt;

const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
const SAFARI: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) \
                      AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

struct TestHarness {
    app: axum::Router,
    paths: DuxPaths,
    _tmp: dux_core::test_scratch::ScratchDir,
}

fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(dir.join("f.txt"), "hello\n").expect("write seed file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
}

fn seed_project(store: &SessionStore, repo: &Path, name: &str, default_provider: Option<&str>) {
    store
        .upsert_project(&ProjectConfig {
            id: "p1".to_string(),
            path: repo.to_string_lossy().into_owned(),
            name: Some(name.to_string()),
            default_provider: default_provider.map(str::to_string),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
        })
        .expect("upsert project");
}

fn seed_session(
    store: &SessionStore,
    repo: &Path,
    id: &str,
    title: &str,
    provider: &str,
    started_providers: Vec<String>,
) {
    let now = chrono::Utc::now();
    store
        .create_session(&AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: ProviderKind::new(provider),
            title: Some(title.to_string()),
            started_providers,
            desired_running: false,
            auto_reopen_enabled: false,
            status: SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: AgentWorkspace::Managed(ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: format!("feat/{id}"),
                initial_branch: format!("feat/{id}"),
                branch_provenance: BranchProvenance::CreatedByDux,
                worktree_path: repo.to_string_lossy().into_owned(),
            }),
        })
        .expect("create session");
}

fn seed_tab(store: &SessionStore, id: &str, session_id: &str, provider: &str) {
    store
        .insert_agent_tab(&AgentTab {
            id: id.to_string(),
            session_id: session_id.to_string(),
            provider: ProviderKind::new(provider),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        })
        .expect("insert tab");
}

fn harness_with(
    config_toml: &str,
    seed_store: impl FnOnce(&SessionStore, &Path),
    tweak_engine: impl FnOnce(&mut dux_core::engine::Engine),
) -> TestHarness {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    init_git_repo(&repo);

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create worktrees dir");
    std::fs::write(
        &paths.config_path,
        config_toml.replace("__REPO__", &repo.to_string_lossy()),
    )
    .expect("write config.toml");

    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        seed_store(&store, &repo);
    }

    let mut engine = bootstrap_engine(&paths).expect("bootstrap engine");
    tweak_engine(&mut engine);
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    TestHarness {
        app,
        paths,
        _tmp: tmp,
    }
}

fn attach_live_cat(engine: &mut dux_core::engine::Engine, session_id: &str) {
    let session = engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .expect("find session");
    let worktree = session.directory().to_string();
    let slot_id = session.slot_tab_id().to_owned();
    let pty = dux_core::pty::PtyClient::spawn_with_env(
        "cat",
        &[],
        Path::new(&worktree),
        24,
        80,
        100,
        &[],
    )
    .expect("spawn cat pty");
    engine.providers.insert(slot_id, pty);
}

async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("build GET request"),
        )
        .await
        .expect("execute GET");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read GET body");
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

/// `/api/v1/workspace` serves the cached spine refreshed every N engine ticks,
/// so wait for the published session row to reflect the requested provider.
async fn wait_for_workspace_session_provider(
    app: &axum::Router,
    session_id: &str,
    expected_provider: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (_, workspace) = get_json(app, "/api/v1/workspace").await;
        let row = workspace["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .find(|s| s["id"] == session_id)
            .expect("session row")
            .clone();
        if row["provider"] == expected_provider {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "workspace never published {session_id} moved to {expected_provider}; last row: {row}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn put_json(app: &axum::Router, uri: &str, payload: &Value) -> (StatusCode, Value) {
    let body = serde_json::to_vec(payload).expect("serialize PUT body");
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .expect("build PUT request"),
        )
        .await
        .expect("execute PUT");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read PUT body");
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

/// The sentence of an answer: the envelope's `message`, or a plain-text body.
fn sentence(body: &Value) -> &str {
    body["message"]
        .as_str()
        .or_else(|| body.as_str())
        .unwrap_or_default()
}

/// [`put_json`], with the reply's operation header, and its reason header or its
/// failure header when it has no reason (a 202 still being written).
async fn put_json_stated(
    app: &axum::Router,
    uri: &str,
    payload: &Value,
) -> (StatusCode, Value, Option<String>, Option<String>) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(payload).expect("serialize PUT body"),
                ))
                .expect("build PUT request"),
        )
        .await
        .expect("execute PUT");
    let status = resp.status();
    let operation = resp
        .headers()
        .get(dux_core::client::stated::OPERATION_HEADER)
        .map(|value| value.to_str().expect("a text header").to_string());
    let failure = resp
        .headers()
        .get(dux_core::answer::REASON_HEADER)
        .map(|value| value.to_str().expect("a text header").to_string());
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read PUT body");
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value, operation, failure)
}

/// A body the provider save cannot read answers `400 invalid` in the envelope,
/// carrying the reason in `x-dux-reason`.
#[tokio::test]
async fn put_providers_cannot_read_its_body_answers_invalid() {
    let h = harness_with("", |_, _| {}, |_| {});
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from("{"))
                .expect("build PUT request"),
        )
        .await
        .expect("execute PUT");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|value| value.to_str().ok()),
        Some("invalid")
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read PUT body");
    let body: Value = serde_json::from_slice(&bytes).expect("the envelope");
    assert_eq!(body["error"], "invalid", "{body}");
}

fn save_payload_from_get(view: &Value) -> Value {
    let entries: Vec<Value> = view["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .map(|p| json!({ "name": p["name"], "settings": p["settings"] }))
        .collect();
    json!({
        "providers": entries,
        "default_provider": view["default_provider"],
        "version": view["version"],
    })
}

fn find_provider<'a>(view: &'a Value, name: &str) -> &'a Value {
    view["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("missing provider {name} in {view}"))
}

async fn serve_app(app: axum::Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind listener");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve router");
    });
    addr
}

async fn connect_events_ws(
    addr: SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let req = format!("ws://{addr}/ws/events")
        .into_client_request()
        .expect("events ws request");
    let (ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect /ws/events");
    ws
}

async fn collect_status_frames(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    window: Duration,
) -> Vec<Value> {
    let mut frames = Vec::new();
    let deadline = tokio::time::Instant::now() + window;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining.min(Duration::from_millis(150)), ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Ok(frame) = serde_json::from_str::<Value>(&text)
                    && matches!(
                        frame.get("event").and_then(Value::as_str),
                        Some("status" | "status_cleared")
                    )
                {
                    frames.push(frame);
                }
            }
            Ok(Some(Ok(_))) | Err(_) => {}
            Ok(Some(Err(_)) | None) => break,
        }
    }
    frames
}

async fn serve_and_drive_s1(
    app: axum::Router,
    firefox_page: &str,
) -> (
    SocketAddr,
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let addr = serve_app(app).await;

    let mut ws_req = format!("ws://{addr}/ws/sessions/s1/pty?page={firefox_page}")
        .into_client_request()
        .expect("ws request");
    ws_req
        .headers_mut()
        .insert("user-agent", FIREFOX.parse().expect("ua header"));
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("connect ws");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(frame) = serde_json::from_str::<Value>(&text)
            && frame["event"] == "connected"
        {
            break;
        }
    }
    ws.send(Message::Text(
        r#"{"rows":30,"cols":100,"takeover":true}"#.into(),
    ))
    .await
    .expect("send takeover");
    tokio::time::sleep(Duration::from_millis(100)).await;
    (addr, ws)
}

#[tokio::test]
async fn get_providers_returns_running_config_shipped_values_version_and_usage() {
    let initial_toml = r#"
[defaults]
provider = "codex"

[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", Vec::new());
            seed_tab(store, "tab-1", "s1", "mytool");
        },
        |_| {},
    );

    // Edit config.toml on disk without reloading: GET /api/v1/providers must
    // still reflect the running engine's config.
    std::fs::write(
        &h.paths.config_path,
        "[defaults]\nprovider = \"claude\"\n\n[providers.diskonly]\ncommand = \"true\"\n",
    )
    .expect("overwrite disk config");

    let (status, body) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (boot_status, boot) = get_json(&h.app, "/api/v1/bootstrap").await;
    assert_eq!(boot_status, StatusCode::OK);
    assert_eq!(body["default_provider"], "codex");
    assert_eq!(body["version"], boot["providers_version"]);
    assert_ne!(body["version"].as_str().unwrap_or_default(), "");
    assert!(
        body["providers"]
            .as_array()
            .expect("providers array")
            .iter()
            .all(|p| p["name"] != "diskonly")
    );

    let claude = find_provider(&body, "claude");
    assert_eq!(claude["built_in"], true);
    assert_eq!(claude["settings"], claude["shipped"]);
    assert_eq!(claude["settings"]["resume_wait_timeout_ms"], 0);
    assert_eq!(claude["settings"]["web_dragdrop_paste"], "bare");

    let codex = find_provider(&body, "codex");
    assert_eq!(codex["built_in"], true);
    assert_eq!(codex["settings"], codex["shipped"]);
    assert_eq!(codex["settings"]["web_dragdrop_paste"], "single_quoted");
    assert_eq!(codex["usage"]["is_default"], true);
    assert_eq!(codex["usage"]["projects"], json!([]));

    let opencode = find_provider(&body, "opencode");
    assert_eq!(opencode["settings"]["resume_wait_timeout_ms"], 3000);
    assert_eq!(opencode["settings"], opencode["shipped"]);

    let copilot = find_provider(&body, "copilot");
    assert_eq!(copilot["settings"]["resume_args"], json!([]));
    assert_eq!(copilot["settings"], copilot["shipped"]);

    let mytool = find_provider(&body, "mytool");
    assert_eq!(mytool["built_in"], false);
    assert!(mytool["shipped"].is_null());
    assert_eq!(mytool["settings"]["command"], "sh");
    assert_eq!(mytool["settings"]["args"], json!(["-c", "exec cat"]));
    assert_eq!(mytool["settings"]["resume_args"], json!([]));
    assert_eq!(mytool["settings"]["resume_wait_timeout_ms"], 0);
    assert!(mytool["settings"]["install_hint"].is_null());
    assert!(mytool["settings"]["forward_scroll"].is_null());
    assert_eq!(mytool["settings"]["web_dragdrop_paste"], "bare");
    assert_eq!(mytool["usage"]["is_default"], false);
    assert_eq!(
        mytool["usage"]["projects"],
        json!([{ "id": "p1", "name": "api" }])
    );
    assert_eq!(
        mytool["usage"]["agents"],
        json!([{ "id": "s1", "name": "alpha", "running": false }])
    );
    assert_eq!(
        mytool["usage"]["tabs"],
        json!([{ "id": "tab-1", "session_id": "s1", "agent_name": "alpha", "running": false }])
    );
}

#[tokio::test]
async fn get_providers_lists_the_clis_dux_knows_in_its_order() {
    let h = harness_with("", |_, _| {}, |_| {});

    let (status, body) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let sent: Vec<(&str, &str, bool)> = body["clis"]
        .as_array()
        .expect("clis array")
        .iter()
        .map(|cli| {
            (
                cli["name"].as_str().expect("a name"),
                cli["display_name"].as_str().expect("a display name"),
                cli["hook_needs_approval"].as_bool().expect("a flag"),
            )
        })
        .collect();
    let known: Vec<(&str, &str, bool)> = dux_core::known_cli::KnownCli::ALL
        .iter()
        .map(|cli| (cli.as_str(), cli.display_name(), cli.hook_needs_approval()))
        .collect();
    assert_eq!(sent, known);
}

#[tokio::test]
async fn get_providers_usage_reports_configured_provider_even_when_live_tab_is_pinned() {
    let initial_toml = "[providers.mytool]\ncommand = \"sh\"\nargs = [\"-c\", \"exec cat\"]\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "pinned-agent", "claude", Vec::new());
        },
        |engine| {
            dux_core::test_provider::defuse_config(&mut engine.config);
            engine.config.providers.commands.insert(
                "mytool".to_string(),
                ProviderCommandConfig {
                    command: "sh".to_string(),
                    args: vec!["-c".to_string(), "exec cat".to_string()],
                    ..Default::default()
                },
            );
            attach_live_cat(engine, "s1");
            engine
                .apply_wire(dux_core::wire::WireCommand::ChangeAgentProvider {
                    session_id: "s1".to_string(),
                    provider: "mytool".to_string(),
                })
                .expect("retarget live agent to mytool");
        },
    );

    let (status, body) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(find_provider(&body, "claude")["usage"]["agents"], json!([]));
    assert_eq!(
        find_provider(&body, "mytool")["usage"]["agents"],
        json!([{ "id": "s1", "name": "pinned-agent", "running": true }])
    );
}

#[tokio::test]
async fn put_providers_adds_edits_and_preserves_comments_and_other_providers() {
    let initial_toml = "\
# top comment
[ui]
left_width_pct = 25

# custom provider comment
[providers.mytool]
command = \"sh\" # keep inline
args = [\"-c\", \"exec cat\"]
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let old_version = initial["version"].as_str().expect("version").to_string();

    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "claude" {
            entry["settings"]["args"] = json!(["--fast"]);
        }
    }
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({
            "name": "aider",
            "settings": {
                "command": "sh",
                "args": ["-c", "exec cat"],
                "resume_args": ["--restore-chat-history"],
                "resume_wait_timeout_ms": 1500,
                "install_hint": "pip install aider-chat",
                "forward_scroll": true,
                "web_dragdrop_paste": "double_quoted",
            }
        }));

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let new_version = reply["version"].as_str().expect("new version");
    assert_ne!(new_version, old_version);
    assert_eq!(reply["default_provider"], "claude");
    assert!(reply["message"].as_str().is_some_and(|m| m.ends_with('.')));

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(after["version"], new_version);
    let aider = find_provider(&after, "aider");
    assert_eq!(aider["built_in"], false);
    assert_eq!(aider["settings"]["command"], "sh");
    assert_eq!(
        aider["settings"]["resume_args"],
        json!(["--restore-chat-history"])
    );
    assert_eq!(aider["settings"]["resume_wait_timeout_ms"], 1500);
    assert_eq!(aider["settings"]["install_hint"], "pip install aider-chat");
    assert_eq!(aider["settings"]["forward_scroll"], true);
    assert_eq!(aider["settings"]["web_dragdrop_paste"], "double_quoted");
    assert_eq!(
        find_provider(&after, "claude")["settings"]["args"],
        json!(["--fast"])
    );

    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    for kept in [
        "# top comment",
        "# custom provider comment",
        "# keep inline",
        "left_width_pct = 25",
        "[providers.aider]",
    ] {
        assert!(disk.contains(kept), "missing {kept:?} in:\n{disk}");
    }

    let reloaded = dux_core::config::load_config(&h.paths).expect("reloads cleanly");
    assert!(reloaded.providers.commands.contains_key("aider"));
    assert_eq!(reloaded.providers.commands["claude"].args, vec!["--fast"]);
}

#[tokio::test]
async fn put_providers_edits_builtin_overrides_and_puts_back_shipped_values_surviving_reload() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().expect("providers") {
        match entry["name"].as_str().expect("name") {
            "claude" => entry["settings"]["resume_args"] = json!([]),
            "opencode" => entry["settings"]["resume_wait_timeout_ms"] = json!(0),
            "codex" => entry["settings"]["web_dragdrop_paste"] = json!("bare"),
            _ => {}
        }
    }

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let reloaded = dux_core::config::load_config_for_reload(&h.paths).expect("reload");
    assert_eq!(
        reloaded.providers.commands["claude"].resume_args,
        Some(Vec::new())
    );
    assert_eq!(
        reloaded.providers.commands["opencode"].resume_wait_timeout_ms,
        Some(0)
    );
    assert_eq!(
        reloaded.providers.commands["codex"]
            .web_dragdrop_paste
            .as_deref(),
        Some("bare")
    );

    let (_, edited) = get_json(&h.app, "/api/v1/providers").await;
    let mut restore = save_payload_from_get(&edited);
    for (entry, view) in restore["providers"]
        .as_array_mut()
        .expect("providers")
        .iter_mut()
        .zip(edited["providers"].as_array().expect("edited providers"))
    {
        if view["built_in"] == true {
            entry["settings"] = view["shipped"].clone();
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &restore).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let (_, restored) = get_json(&h.app, "/api/v1/providers").await;
    for p in restored["providers"]
        .as_array()
        .expect("restored providers")
    {
        if p["built_in"] == true {
            assert_eq!(p["settings"], p["shipped"], "provider {}", p["name"]);
        }
    }
}

/// A provider save whose config.toml write outlasts the wait answers 202 with
/// the sentence, refuses a second save meanwhile, and is adopted once it lands.
#[tokio::test]
async fn put_providers_still_being_written_is_accepted_and_adopted_once_it_lands() {
    let h = harness_with(
        "",
        |_, _| {},
        |engine| {
            engine
                .config_writer
                .set_eager_wait(Duration::from_millis(50));
        },
    );
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({"name": "aider", "settings": {"command": "sh"}}));
    let held = dux_core::config_write::ConfigFileLock::acquire(&h.paths.config_path)
        .expect("hold the write lock");

    let (status, reply, operation, failure) =
        put_json_stated(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    assert_eq!(
        failure, None,
        "the write is stated on its record, not as a failure: {reply}"
    );
    let record_id = reply["id"].as_str().expect("the record's id");
    assert_eq!(operation.as_deref(), Some(record_id), "{reply}");
    assert_eq!(reply["kind"], "config.write", "{reply}");
    assert_eq!(reply["state"], "running", "{reply}");
    let (_, meanwhile) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(meanwhile["version"], initial["version"], "not adopted yet");
    let (status, refused, _, failure) =
        put_json_stated(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(failure.as_deref(), Some("in-the-way"));
    assert!(
        sentence(&refused).contains("still being written"),
        "{refused}"
    );

    drop(held);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, after) = get_json(&h.app, "/api/v1/providers").await;
            if after["providers"]
                .as_array()
                .is_some_and(|all| all.iter().any(|p| p["name"] == "aider"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the late save is adopted");
    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    assert!(disk.contains("[providers.aider]"), "{disk}");
}

/// A provider write that lands while updating the stored references fails is
/// partly applied: the record says so, naming the half that landed and the half
/// that did not.
#[tokio::test]
async fn a_late_provider_write_whose_stored_references_fail_is_partly_applied() {
    let h = harness_with(
        "[providers.mytool]\ncommand = \"sh\"\n",
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", Vec::new());
        },
        |engine| {
            engine
                .config_writer
                .set_eager_wait(Duration::from_millis(50));
        },
    );
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");
    let held = dux_core::config_write::ConfigFileLock::acquire(&h.paths.config_path)
        .expect("hold the write");

    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&payload).expect("serialize providers"),
                ))
                .expect("build PUT request"),
        )
        .await
        .expect("execute PUT");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response
            .headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|value| value.to_str().ok()),
        None,
        "a 202 carries no reason header"
    );
    let operation = response
        .headers()
        .get(dux_core::client::stated::OPERATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .expect("the record to wait on")
        .to_string();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read the record");
    let record: Value = serde_json::from_slice(&bytes).expect("the record");
    assert_eq!(record["id"], operation, "{record}");
    assert_eq!(record["kind"], "config.write", "{record}");
    assert_eq!(record["state"], "running", "{record}");

    {
        let conn = rusqlite::Connection::open(&h.paths.sessions_db_path).expect("open raw db");
        conn.execute_batch(
            "CREATE TRIGGER fail_session_update BEFORE UPDATE ON agent_sessions \
             BEGIN SELECT RAISE(ABORT, 'simulated db fault'); END;",
        )
        .expect("install failing trigger");
    }
    drop(held);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let record = loop {
        let (_, record) = get_json(&h.app, &format!("/api/v1/operations/{operation}")).await;
        if record["state"] != "running" && record["state"] != "unknown" {
            break record;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the record never ended: {record}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(record["state"], "partial", "{record}");
    let message = record["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("dux finished writing the provider settings to config.toml"),
        "{record}"
    );
    assert!(
        message.contains("updating the agents' stored provider references failed"),
        "{record}"
    );

    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    assert!(!disk.contains("[providers.mytool]"), "{disk}");
    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_sessions().expect("sessions")[0]
            .provider
            .as_str(),
        "mytool",
        "the stored reference did not move"
    );
}

/// A provider save whose commit of stored references fails and whose restoring
/// write fails at once answers 500 with the half-saved statement and the record
/// a program reads it by, and that record reads partly applied.
#[tokio::test]
async fn a_provider_save_whose_commit_and_put_back_both_fail_answers_half_saved() {
    use std::os::unix::fs::PermissionsExt;

    let h = harness_with(
        "[providers.mytool]\ncommand = \"sh\"\n",
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", Vec::new());
        },
        |engine| {
            let folder = engine
                .paths
                .config_path
                .parent()
                .expect("the config folder")
                .to_path_buf();
            engine.fail_next_provider_commit(move || {
                std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500))
                    .expect("make the put-back fail");
            });
        },
    );
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");

    let response = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&payload).expect("serialize providers"),
                ))
                .expect("build PUT request"),
        )
        .await
        .expect("execute PUT");
    let folder = h.paths.config_path.parent().expect("the config folder");
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
        .expect("make the folder writable again");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    assert_eq!(
        header(dux_core::answer::REASON_HEADER).as_deref(),
        Some("half-saved")
    );
    let operation = header(dux_core::client::stated::OPERATION_HEADER).expect("the record");
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read PUT body");
    let body: Value = serde_json::from_slice(&body).expect("the envelope");
    assert_eq!(body["error"], "half-saved", "{body}");
    let message = sentence(&body).to_string();
    assert!(
        message.contains("and putting the provider settings in config.toml back also failed"),
        "{message}"
    );
    let (_, record) = get_json(&h.app, &format!("/api/v1/operations/{operation}")).await;
    assert_eq!(record["state"], "partial", "{record}");
    assert_eq!(record["message"], message.as_str(), "{record}");
}

#[tokio::test]
async fn put_providers_rejects_stale_version_with_409_changed_and_writes_nothing() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let stale_version = initial["version"].clone();

    let mut first = save_payload_from_get(&initial);
    first["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({ "name": "firsttool", "settings": { "command": "true" } }));
    let (status, _) = put_json(&h.app, "/api/v1/providers", &first).await;
    assert_eq!(status, StatusCode::OK);
    let disk_after_first = std::fs::read_to_string(&h.paths.config_path).expect("read config");

    let mut second = save_payload_from_get(&initial);
    second["version"] = stale_version;
    second["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({ "name": "secondtool", "settings": { "command": "true" } }));
    let (status, body) = put_json(&h.app, "/api/v1/providers", &second).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "changed");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("changed") && m.ends_with('.'))
    );
    assert_eq!(
        std::fs::read_to_string(&h.paths.config_path).expect("read config"),
        disk_after_first
    );
}

#[tokio::test]
async fn put_providers_enforces_every_rule_in_c_with_full_sentence_and_writes_nothing() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;

    let assert_refused = |status: StatusCode, body: Value, needle: &str| {
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected 422: {body}"
        );
        assert_eq!(body["error"], "refused", "{body}");
        let text = sentence(&body);
        assert!(
            text.contains(needle) && text.ends_with('.'),
            "expected full sentence containing {needle:?}, got: {text:?}"
        );
    };

    let cases: Vec<(&str, Value)> = vec![
        ("empty", {
            let mut p = save_payload_from_get(&initial);
            p["providers"]
                .as_array_mut()
                .expect("providers")
                .push(json!({ "name": "", "settings": { "command": "true" } }));
            p
        }),
        ("ASCII letters", {
            let mut p = save_payload_from_get(&initial);
            p["providers"]
                .as_array_mut()
                .expect("providers")
                .push(json!({ "name": "bad name", "settings": { "command": "true" } }));
            p
        }),
        ("ASCII letters", {
            let mut p = save_payload_from_get(&initial);
            p["providers"]
                .as_array_mut()
                .expect("providers")
                .push(json!({ "name": "a.b", "settings": { "command": "true" } }));
            p
        }),
        ("more than once", {
            let mut p = save_payload_from_get(&initial);
            let arr = p["providers"].as_array_mut().expect("providers");
            arr.push(json!({ "name": "dup", "settings": { "command": "true" } }));
            arr.push(json!({ "name": "dup", "settings": { "command": "true" } }));
            p
        }),
        ("no command", {
            let mut p = save_payload_from_get(&initial);
            p["providers"]
                .as_array_mut()
                .expect("providers")
                .push(json!({ "name": "nocmd", "settings": { "command": "   " } }));
            p
        }),
        ("file-drop paste format", {
            let mut p = save_payload_from_get(&initial);
            p["providers"].as_array_mut().expect("providers").push(json!({ "name": "badpaste", "settings": { "command": "true", "web_dragdrop_paste": "bogus" } }));
            p
        }),
        ("cannot be removed", {
            let mut p = save_payload_from_get(&initial);
            p["providers"]
                .as_array_mut()
                .expect("providers")
                .retain(|e| e["name"] != "grok");
            p
        }),
        ("cannot be renamed", {
            let mut p = save_payload_from_get(&initial);
            for entry in p["providers"].as_array_mut().expect("providers") {
                if entry["name"] == "claude" {
                    entry["name"] = json!("myclaude");
                    entry["renamed_from"] = json!("claude");
                }
            }
            p
        }),
        ("ghost", {
            let mut p = save_payload_from_get(&initial);
            p["default_provider"] = json!("ghost");
            p
        }),
    ];
    for (needle, bad) in cases {
        let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
        assert_refused(s, b, needle);
    }

    // Case-sensitive distinct names are allowed.
    let mut good = save_payload_from_get(&initial);
    let arr = good["providers"].as_array_mut().expect("providers");
    arr.push(json!({ "name": "MyTool", "settings": { "command": "true" } }));
    arr.push(json!({ "name": "mytool", "settings": { "command": "true" } }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &good).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn put_providers_keeps_running_tab_alive_while_new_launches_use_updated_settings() {
    let initial_toml =
        "[providers.mytool]\ncommand = \"sh\"\nargs = [\"-c\", \"exec cat\", \"before-edit\"]\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "live", "mytool", Vec::new());
        },
        |engine| attach_live_cat(engine, "s1"),
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "mytool" {
            entry["settings"]["args"] = json!(["-c", "exec cat", "after-edit"]);
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    let mytool = find_provider(&after, "mytool");
    assert_eq!(
        mytool["settings"]["args"],
        json!(["-c", "exec cat", "after-edit"])
    );
    assert_eq!(mytool["usage"]["agents"][0]["running"], true);
}

#[tokio::test]
async fn put_providers_deletes_unused_custom_provider_from_memory_and_disk_preserving_comments() {
    let initial_toml = "\
# keep header
[providers.kept]
command = \"sh\" # kept inline

# unused provider
[providers.unused]
command = \"true\"
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "unused");

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(msg.contains("unused") && msg.ends_with('.'), "{reply}");

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert!(
        after["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .all(|p| p["name"] != "unused")
    );
    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    assert!(!disk.contains("[providers.unused]"), "{disk}");
    assert!(disk.contains("# keep header"), "{disk}");
    assert!(disk.contains("# kept inline"), "{disk}");
    assert!(disk.contains("[providers.kept]"), "{disk}");
}

/// A rename keeps the provider's section as the file has it: the comments
/// above and inside it, a key added by hand and where it sits, under the new
/// name, with only what the save changed written into it.
#[tokio::test]
async fn put_providers_rename_keeps_the_sections_comments_and_hand_added_keys() {
    let initial_toml = "\
# keep header
[providers.kept]
command = \"sh\"

# notes on mytool
[providers.mytool]
# the command line
command = \"true\" # inline note
my_own_key = \"hand added\"

[providers.last]
command = \"true\"
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    for provider in payload["providers"].as_array_mut().expect("providers") {
        if provider["name"] == "mytool" {
            provider["name"] = json!("mytool_v2");
            provider["renamed_from"] = json!("mytool");
            provider["settings"]["args"] = json!(["--verbose"]);
        }
    }

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    assert!(!disk.contains("[providers.mytool]"), "{disk}");
    let section = disk
        .split("[providers.mytool_v2]")
        .nth(1)
        .and_then(|rest| rest.split("[providers.last]").next())
        .unwrap_or_else(|| panic!("the renamed section sits where mytool was: {disk}"));
    for kept in [
        "# the command line",
        "command = \"true\" # inline note",
        "my_own_key = \"hand added\"",
        "--verbose",
    ] {
        assert!(section.contains(kept), "{kept} in {section}\n---\n{disk}");
    }
    let before = disk
        .split("[providers.mytool_v2]")
        .next()
        .expect("text before the section");
    assert!(before.trim_end().ends_with("# notes on mytool"), "{disk}");
}

/// A file-drop paste value dux cannot read shows as `bare`; saving the provider
/// as shown writes `bare` in its place, so the file says what dux does.
#[tokio::test]
async fn put_providers_saving_bare_replaces_an_unreadable_paste_value_in_the_file() {
    let initial_toml = "\
[providers.mytool]
command = \"true\"
web_dragdrop_paste = \"bogus\"
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(
        find_provider(&initial, "mytool")["settings"]["web_dragdrop_paste"],
        "bare"
    );
    let payload = save_payload_from_get(&initial);

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let disk = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    assert!(!disk.contains("bogus"), "{disk}");
}

#[tokio::test]
async fn put_providers_deletes_in_use_provider_and_moves_projects_agents_and_tabs_to_default() {
    let initial_toml = r#"
[defaults]
provider = "codex"

[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]

[[projects]]
id = "p1"
name = "api"
path = "__REPO__"
default_provider = "mytool"
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", vec!["mytool".into()]);
            seed_session(store, repo, "s2", "beta", "mytool", vec!["mytool".into()]);
            seed_tab(store, "tab-1", "s1", "mytool");
        },
        |engine| {
            dux_core::test_provider::defuse_config(&mut engine.config);
            attach_live_cat(engine, "s2");
        },
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let msg = reply["message"].as_str().unwrap_or_default();
    for expected in ["mytool", "codex", "api", "alpha", "beta", "tab", "Running"] {
        assert!(msg.contains(expected), "missing {expected:?} in: {msg:?}");
    }

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert!(
        after["providers"]
            .as_array()
            .expect("providers")
            .iter()
            .all(|p| p["name"] != "mytool")
    );
    let codex = find_provider(&after, "codex");
    assert_eq!(
        codex["usage"]["projects"],
        json!([{ "id": "p1", "name": "api" }])
    );
    let codex_agents = codex["usage"]["agents"].as_array().expect("agents");
    assert_eq!(codex_agents.len(), 2);
    assert_eq!(
        codex_agents.iter().find(|a| a["id"] == "s2").expect("s2")["running"],
        true
    );
    assert_eq!(
        codex["usage"]["tabs"],
        json!([{ "id": "tab-1", "session_id": "s1", "agent_name": "alpha", "running": false }])
    );

    let beta_row = wait_for_workspace_session_provider(&h.app, "s2", "codex").await;
    assert_eq!(beta_row["tabs"][0]["has_live_process"], true);
    assert_eq!(beta_row["tabs"][0]["provider"], "mytool");

    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some("codex")
    );
    for s in store.load_sessions().expect("sessions") {
        assert_eq!(s.provider.as_str(), "codex");
        assert!(!s.started_providers.iter().any(|p| p == "codex"));
    }
    for t in store.load_agent_tabs().expect("tabs") {
        assert_eq!(t.provider.as_str(), "codex");
    }
    let reloaded = dux_core::config::load_config(&h.paths).expect("reload");
    assert!(!reloaded.providers.commands.contains_key("mytool"));
    assert_eq!(
        reloaded.projects[0].default_provider.as_deref(),
        Some("codex")
    );
}

#[tokio::test]
async fn put_providers_deleting_default_provider_requires_new_default_and_moves_everything_there() {
    let initial_toml =
        "[defaults]\nprovider = \"mytool\"\n\n[providers.mytool]\ncommand = \"sh\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", Vec::new());
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut no_default = save_payload_from_get(&initial);
    no_default
        .as_object_mut()
        .expect("obj")
        .remove("default_provider");
    no_default["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");
    let (status, err) = put_json(&h.app, "/api/v1/providers", &no_default).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let err_text = sentence(&err);
    assert!(err_text.contains("mytool") && err_text.contains("default"));

    let mut with_default = no_default;
    with_default["default_provider"] = json!("codex");
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &with_default).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["default_provider"], "codex");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(msg.contains("mytool") && msg.contains("codex") && msg.contains("default"));

    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some("codex")
    );
    assert_eq!(
        store.load_sessions().expect("sessions")[0]
            .provider
            .as_str(),
        "codex"
    );
}

#[tokio::test]
async fn put_providers_delete_respects_row_driver_guard() {
    let initial_toml =
        "[providers.mytool]\ncommand = \"sh\"\n\n[providers.unused]\ncommand = \"true\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "driven-agent", "mytool", Vec::new());
        },
        |engine| attach_live_cat(engine, "s1"),
    );

    let firefox_page = "00000000000000000000000000000001";
    let safari_page = "00000000000000000000000000000002";
    let (addr, ws) = serve_and_drive_s1(h.app.clone(), firefox_page).await;
    let client = reqwest::Client::new();

    let initial: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .expect("GET providers")
        .json()
        .await
        .expect("parse json");

    let mut delete_mytool = save_payload_from_get(&initial);
    delete_mytool["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&delete_mytool)
        .send()
        .await
        .expect("PUT delete mytool");
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);
    let locked_body = resp.text().await.expect("locked text");
    let locked_body: serde_json::Value =
        serde_json::from_str(&locked_body).expect("the driven answer's JSON body");
    assert!(
        locked_body["message"]
            .as_str()
            .is_some_and(|message| message.starts_with(
                "This would also change the agent \"driven-agent\", which is being driven from Firefox"
            )),
        "every route answers 423 with the engine's sentence: {locked_body}"
    );

    let mut delete_unused = save_payload_from_get(&initial);
    delete_unused["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "unused");
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&delete_unused)
        .send()
        .await
        .expect("PUT delete unused");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    let after_unused: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .expect("GET providers")
        .json()
        .await
        .expect("parse json");
    let mut force_delete = save_payload_from_get(&after_unused);
    force_delete["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");
    let resp = client
        .put(format!(
            "http://{addr}/api/v1/providers?force_connected=true"
        ))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&force_delete)
        .send()
        .await
        .expect("PUT force delete");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    drop(ws);
}

/// A running tab still on a deleted provider's name is not the new provider
/// added under that name: changing the new one does not ask the device
/// driving that tab's agent.
#[tokio::test]
async fn a_tab_running_a_deleted_provider_is_not_changed_by_saves_of_a_new_provider_of_that_name() {
    let h = harness_with(
        "[providers.mytool]\ncommand = \"sh\"\n",
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "driven-agent", "mytool", Vec::new());
        },
        |engine| attach_live_cat(engine, "s1"),
    );
    let firefox_page = "00000000000000000000000000000001";
    let safari_page = "00000000000000000000000000000002";
    let (addr, ws) = serve_and_drive_s1(h.app.clone(), firefox_page).await;
    let client = reqwest::Client::new();
    let get = || async {
        client
            .get(format!("http://{addr}/api/v1/providers"))
            .send()
            .await
            .expect("GET providers")
            .json::<Value>()
            .await
            .expect("parse json")
    };

    let mut replace = save_payload_from_get(&get().await);
    let providers = replace["providers"].as_array_mut().expect("providers");
    providers.retain(|p| p["name"] != "mytool");
    providers.push(json!({ "name": "mytool", "is_new": true, "settings": { "command": "true" } }));
    let resp = client
        .put(format!(
            "http://{addr}/api/v1/providers?force_connected=true"
        ))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&replace)
        .send()
        .await
        .expect("PUT replace mytool");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    let mut rename = save_payload_from_get(&get().await);
    for entry in rename["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "mytool" {
            entry["name"] = json!("mytool2");
            entry["renamed_from"] = json!("mytool");
        }
    }
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&rename)
        .send()
        .await
        .expect("PUT rename new mytool");
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    drop(ws);
}

fn assert_renamed_persisted(paths: &DuxPaths, expected: &str) {
    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some(expected)
    );
    let db_sessions = store.load_sessions().expect("sessions");
    let s1 = db_sessions.iter().find(|s| s.id == "s1").expect("s1");
    assert_eq!(s1.provider.as_str(), expected);
    assert_eq!(s1.started_providers, vec!["claude", expected]);
    let s2 = db_sessions.iter().find(|s| s.id == "s2").expect("s2");
    assert_eq!(s2.started_providers, vec![expected]);
    let db_tabs = store.load_agent_tabs().expect("tabs");
    for tab_id in ["tab-1", "s1-slot"] {
        assert_eq!(
            db_tabs
                .iter()
                .find(|t| t.id == tab_id)
                .expect(tab_id)
                .provider
                .as_str(),
            expected
        );
    }
    let reloaded = dux_core::config::load_config(paths).expect("reload");
    assert_eq!(reloaded.defaults.provider, expected);
    assert!(reloaded.providers.commands.contains_key(expected));
    assert_eq!(
        reloaded.projects[0].default_provider.as_deref(),
        Some(expected)
    );
}

#[tokio::test]
async fn put_providers_renames_custom_provider_and_moves_default_projects_agents_tabs_and_resume_history()
 {
    let initial_toml = r#"
[defaults]
provider = "mytool"

[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]
resume_args = ["--continue"]

[[projects]]
id = "p1"
name = "api"
path = "__REPO__"
default_provider = "mytool"
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(
                store,
                repo,
                "s1",
                "alpha",
                "mytool",
                vec!["claude".into(), "mytool".into()],
            );
            seed_session(store, repo, "s2", "beta", "claude", vec!["mytool".into()]);
            seed_tab(store, "tab-1", "s2", "mytool");
        },
        |engine| {
            dux_core::test_provider::defuse_config(&mut engine.config);
            engine
                .config
                .providers
                .commands
                .get_mut("mytool")
                .expect("mytool")
                .resume_args = Some(vec!["--continue".to_string()]);
        },
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload
        .as_object_mut()
        .expect("obj")
        .remove("default_provider");
    for entry in payload["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "mytool" {
            entry["name"] = json!("mytool_v2");
            entry["renamed_from"] = json!("mytool");
        }
    }

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["default_provider"], "mytool_v2");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(msg.contains("mytool") && msg.contains("mytool_v2") && msg.ends_with('.'));

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    let v2 = find_provider(&after, "mytool_v2");
    assert_eq!(v2["usage"]["is_default"], true);
    assert_eq!(
        v2["usage"]["projects"],
        json!([{ "id": "p1", "name": "api" }])
    );
    assert_eq!(
        v2["usage"]["agents"],
        json!([{ "id": "s1", "name": "alpha", "running": false }])
    );
    assert_eq!(
        v2["usage"]["tabs"],
        json!([{ "id": "tab-1", "session_id": "s2", "agent_name": "beta", "running": false }])
    );

    assert_renamed_persisted(&h.paths, "mytool_v2");

    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions/s1/reconnect")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .expect("reconnect req"),
        )
        .await
        .expect("reconnect");
    assert_eq!(
        resp.status(),
        StatusCode::ACCEPTED,
        "the launch runs on under the reconnect's record"
    );
}

#[tokio::test]
async fn put_providers_supports_simultaneous_swap_and_rename_plus_reuse_and_refuses_bad_renames() {
    let initial_toml =
        "[providers.alpha]\ncommand = \"sh\"\n\n[providers.beta]\ncommand = \"sh\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "s1", "alpha", vec!["alpha".into()]);
            seed_session(store, repo, "s2", "s2", "beta", vec!["beta".into()]);
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;

    let mut bad = save_payload_from_get(&initial);
    bad["providers"].as_array_mut().expect("providers").push(
        json!({ "name": "gamma", "renamed_from": "ghost", "settings": { "command": "true" } }),
    );
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert!(sentence(&b).contains("ghost"));

    let mut dup = save_payload_from_get(&initial);
    for entry in dup["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "alpha" {
            entry["name"] = json!("alpha1");
            entry["renamed_from"] = json!("alpha");
        }
    }
    dup["providers"].as_array_mut().expect("providers").push(
        json!({ "name": "alpha2", "renamed_from": "alpha", "settings": { "command": "true" } }),
    );
    let (s, b) = put_json(&h.app, "/api/v1/providers", &dup).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
    assert!(sentence(&b).contains("more than once"));

    let mut swap = save_payload_from_get(&initial);
    for entry in swap["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "alpha" {
            entry["name"] = json!("beta");
            entry["renamed_from"] = json!("alpha");
        } else if entry["name"] == "beta" {
            entry["name"] = json!("alpha");
            entry["renamed_from"] = json!("beta");
        }
    }
    let (s, reply) = put_json(&h.app, "/api/v1/providers", &swap).await;
    assert_eq!(s, StatusCode::OK, "{reply}");

    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    let sessions = store.load_sessions().expect("sessions");
    let s1 = sessions.iter().find(|s| s.id == "s1").expect("s1");
    let s2 = sessions.iter().find(|s| s.id == "s2").expect("s2");
    assert_eq!(s1.provider.as_str(), "beta");
    assert_eq!(s1.started_providers, vec!["beta"]);
    assert_eq!(s2.provider.as_str(), "alpha");
    assert_eq!(s2.started_providers, vec!["alpha"]);

    let (_, after_swap) = get_json(&h.app, "/api/v1/providers").await;
    let mut reuse = save_payload_from_get(&after_swap);
    for entry in reuse["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "alpha" {
            entry["name"] = json!("alpha_old");
            entry["renamed_from"] = json!("alpha");
        }
    }
    reuse["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({ "name": "alpha", "settings": { "command": "true" } }));
    let (s, reply) = put_json(&h.app, "/api/v1/providers", &reuse).await;
    assert_eq!(s, StatusCode::OK, "{reply}");

    let (_, after_reuse) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(
        find_provider(&after_reuse, "alpha_old")["usage"]["agents"],
        json!([{ "id": "s2", "name": "s2", "running": false }])
    );
    assert_eq!(
        find_provider(&after_reuse, "alpha")["usage"]["agents"],
        json!([])
    );
}

#[tokio::test]
async fn put_providers_rename_respects_row_driver_guard_including_started_providers() {
    let initial_toml = "[providers.mytool]\ncommand = \"sh\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(
                store,
                repo,
                "s1",
                "driven-resume",
                "claude",
                vec!["mytool".into()],
            );
        },
        |engine| attach_live_cat(engine, "s1"),
    );

    let firefox_page = "00000000000000000000000000000011";
    let safari_page = "00000000000000000000000000000012";
    let (addr, ws) = serve_and_drive_s1(h.app.clone(), firefox_page).await;
    let client = reqwest::Client::new();

    let initial: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .expect("GET providers")
        .json()
        .await
        .expect("parse json");

    let mut rename = save_payload_from_get(&initial);
    for entry in rename["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "mytool" {
            entry["name"] = json!("mytool_v2");
            entry["renamed_from"] = json!("mytool");
        }
    }

    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&rename)
        .send()
        .await
        .expect("PUT rename from Safari");
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);
    let locked = resp.text().await.expect("locked text");
    assert!(locked.contains("driven-resume") && locked.contains("Firefox"));

    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", FIREFOX)
        .header("x-dux-page", firefox_page)
        .json(&rename)
        .send()
        .await
        .expect("PUT rename from Firefox");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    drop(ws);
}

#[tokio::test]
async fn reconnect_with_missing_provider_completes_operation_and_resolves_busy() {
    let initial_toml = "[defaults]\nprovider = \"codex\"\n\n\
                        [providers.codex]\ncommand = \"sh\"\nargs = [\"-c\", \"exec cat\"]\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "missing-reconnect", "echo", Vec::new());
        },
        |_| {},
    );
    let addr = serve_app(h.app.clone()).await;
    let mut events_ws = connect_events_ws(addr).await;
    // Drain boot replay before starting the reconnect.
    let _ = collect_status_frames(&mut events_ws, Duration::from_millis(250)).await;

    let client = reqwest::Client::new();
    let accepted = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/reconnect?operation=1"
        ))
        .json(&json!({}))
        .send()
        .await
        .expect("POST reconnect");
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    let op: Value = accepted.json().await.expect("parse accepted op");
    let op_id = op["id"].as_str().expect("op id");

    let finished: Value = client
        .get(format!(
            "http://{addr}/api/v1/operations/{op_id}?wait_seconds=3"
        ))
        .send()
        .await
        .expect("GET operation")
        .json()
        .await
        .expect("parse operation");
    assert_eq!(
        finished["state"], "succeeded",
        "missing-provider reconnect operation must finish instead of hanging: {finished}"
    );

    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    let busy_key = frames
        .iter()
        .find_map(|f| {
            (f["event"] == "status" && f["tone"] == "busy")
                .then(|| f["key"].as_str().map(str::to_string))
                .flatten()
        })
        .expect("reconnect must emit a keyed busy status");
    assert!(
        frames.iter().any(|f| {
            f["event"] == "status"
                && f["key"].as_str() == Some(busy_key.as_str())
                && f["tone"] != "busy"
        }),
        "keyed busy {busy_key} must receive a final status: {frames:?}"
    );
    assert!(
        frames.iter().any(|f| {
            f["event"] == "status"
                && f["tone"] == "warning"
                && f["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("echo") && m.contains("codex"))
        }),
        "missing-provider warning must still be broadcast: {frames:?}"
    );

    // Admission hold on s1 must be released once the launch finishes.
    let stop = client
        .post(format!("http://{addr}/api/v1/sessions/s1/kill"))
        .send()
        .await
        .expect("POST kill");
    assert_eq!(
        stop.status(),
        reqwest::StatusCode::ACCEPTED,
        "agent admission hold must be released after missing-provider reconnect, so the stop \
         is taken and runs on under its record"
    );
    drop(events_ws);
}

#[tokio::test]
async fn dormant_tab_start_with_missing_provider_completes_operation_on_ready_and_failure() {
    let initial_toml = "[defaults]\nprovider = \"codex\"\n\n\
                        [providers.codex]\ncommand = \"sh\"\nargs = [\"-c\", \"exec cat\"]\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "tab-owner", "codex", Vec::new());
            seed_tab(store, "tab-ok", "s1", "echo");
        },
        |_| {},
    );
    let addr = serve_app(h.app.clone()).await;
    let mut events_ws = connect_events_ws(addr).await;
    let _ = collect_status_frames(&mut events_ws, Duration::from_millis(250)).await;

    let client = reqwest::Client::new();
    let accepted = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/tab-ok/start?operation=1"
        ))
        .send()
        .await
        .expect("POST tab start");
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    let op: Value = accepted.json().await.expect("parse tab op");
    let op_id = op["id"].as_str().expect("op id");

    let finished: Value = client
        .get(format!(
            "http://{addr}/api/v1/operations/{op_id}?wait_seconds=3"
        ))
        .send()
        .await
        .expect("GET tab op")
        .json()
        .await
        .expect("parse tab op");
    assert_eq!(
        finished["state"], "succeeded",
        "missing-provider tab start must finish: {finished}"
    );

    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    assert!(
        frames
            .iter()
            .any(|f| { f["event"] == "status" && f["key"].as_str() == Some("tab-launch-tab-ok") }),
        "tab-launch-tab-ok status must be emitted: {frames:?}"
    );
    drop(events_ws);

    // Failure path: fallback provider binary does not exist.
    let fail_toml = "[defaults]\nprovider = \"codex\"\n\n\
                     [providers.codex]\ncommand = \"dux-nonexistent-binary-for-test\"\n";
    let h_fail = harness_with(
        fail_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "tab-owner", "codex", Vec::new());
            seed_tab(store, "tab-fail", "s1", "echo");
        },
        |_| {},
    );
    let fail_addr = serve_app(h_fail.app.clone()).await;
    let mut fail_ws = connect_events_ws(fail_addr).await;
    let _ = collect_status_frames(&mut fail_ws, Duration::from_millis(250)).await;

    let accepted = client
        .post(format!(
            "http://{fail_addr}/api/v1/sessions/s1/tabs/tab-fail/start?operation=1"
        ))
        .send()
        .await
        .expect("POST tab fail start");
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    let op: Value = accepted.json().await.expect("parse fail tab op");
    let op_id = op["id"].as_str().expect("op id");

    let finished: Value = client
        .get(format!(
            "http://{fail_addr}/api/v1/operations/{op_id}?wait_seconds=3"
        ))
        .send()
        .await
        .expect("GET fail tab op")
        .json()
        .await
        .expect("parse fail tab op");
    assert_eq!(
        finished["state"], "failed",
        "failed missing-provider tab start must finish as failed: {finished}"
    );

    let fail_frames = collect_status_frames(&mut fail_ws, Duration::from_millis(400)).await;
    assert!(
        fail_frames.iter().any(|f| {
            f["event"] == "status"
                && f["tone"] == "warning"
                && f["key"].as_str() == Some("tab-launch-tab-fail")
        }),
        "tab-launch-tab-fail warning must be emitted to clear browser retry latch: {fail_frames:?}"
    );
    drop(fail_ws);
}

async fn serve_and_drive_session(
    app: axum::Router,
    session_id: &str,
    firefox_page: &str,
) -> (
    SocketAddr,
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let addr = serve_app(app).await;
    let mut ws_req = format!("ws://{addr}/ws/sessions/{session_id}/pty?page={firefox_page}")
        .into_client_request()
        .expect("ws request");
    ws_req
        .headers_mut()
        .insert("user-agent", FIREFOX.parse().expect("ua header"));
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("connect ws");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(frame) = serde_json::from_str::<Value>(&text)
            && frame["event"] == "connected"
        {
            break;
        }
    }
    ws.send(Message::Text(
        r#"{"rows":30,"cols":100,"takeover":true}"#.into(),
    ))
    .await
    .expect("send takeover");
    tokio::time::sleep(Duration::from_millis(100)).await;
    (addr, ws)
}

fn rename_a_to_b_deleting_b_payload(initial: &Value, default_provider: Option<&str>) -> Value {
    let mut payload = save_payload_from_get(initial);
    let arr = payload["providers"].as_array_mut().expect("providers");
    arr.retain(|entry| entry["name"] != "b");
    for entry in arr.iter_mut() {
        if entry["name"] == "a" {
            entry["name"] = json!("b");
            entry["renamed_from"] = json!("a");
        }
    }
    match default_provider {
        Some(def) => payload["default_provider"] = json!(def),
        None => {
            payload
                .as_object_mut()
                .expect("obj")
                .remove("default_provider");
        }
    }
    payload
}

#[tokio::test]
async fn deleting_b_while_renaming_a_to_b_moves_b_users_prunes_history_and_guards_driven_b() {
    let initial_toml = "\
[defaults]
provider = \"b\"

[providers.a]
command = \"sh\"
args = [\"-c\", \"exec cat\", \"cli-a\"]
resume_args = [\"--continue\"]

[providers.b]
command = \"sh\"
args = [\"-c\", \"exec cat\", \"cli-b\"]
resume_args = [\"--continue\"]
";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "p2-uses-b", Some("b"));
            seed_session(store, repo, "s1", "agent-a", "a", vec!["a".into()]);
            seed_session(store, repo, "s2", "agent-b", "b", vec!["b".into()]);
            seed_session(
                store,
                repo,
                "s3",
                "agent-both",
                "claude",
                vec!["a".into(), "b".into()],
            );
            seed_tab(store, "tab-b", "s3", "b");
        },
        |engine| attach_live_cat(engine, "s2"),
    );

    let firefox_page = "00000000000000000000000000000021";
    let safari_page = "00000000000000000000000000000022";
    let (addr, ws) = serve_and_drive_session(h.app.clone(), "s2", firefox_page).await;

    let client = reqwest::Client::new();
    let initial: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .expect("GET providers")
        .json()
        .await
        .expect("parse json");

    // Omitting default_provider while deleting old `b` (the current default) must be refused.
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", FIREFOX)
        .header("x-dux-page", firefox_page)
        .json(&rename_a_to_b_deleting_b_payload(&initial, None))
        .send()
        .await
        .expect("PUT without replacement default");
    assert_eq!(resp.status(), reqwest::StatusCode::UNPROCESSABLE_ENTITY);

    // Safari attempting the valid save while Firefox drives s2 (on old `b`) must get 423 Locked.
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&rename_a_to_b_deleting_b_payload(&initial, Some("claude")))
        .send()
        .await
        .expect("PUT from Safari");
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);

    // Firefox (driver of s2) performs the save with replacement default `claude`.
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", FIREFOX)
        .header("x-dux-page", firefox_page)
        .json(&rename_a_to_b_deleting_b_payload(&initial, Some("claude")))
        .send()
        .await
        .expect("PUT from Firefox");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let reply: Value = resp.json().await.expect("reply json");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(msg.contains("Renamed") && msg.contains("Removed") && msg.contains("claude"));

    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some("claude")
    );
    let sessions = store.load_sessions().expect("sessions");
    let s1 = sessions.iter().find(|s| s.id == "s1").expect("s1");
    let s2 = sessions.iter().find(|s| s.id == "s2").expect("s2");
    let s3 = sessions.iter().find(|s| s.id == "s3").expect("s3");
    assert_eq!(s1.provider.as_str(), "b");
    assert_eq!(s1.started_providers, vec!["b"]);
    assert_eq!(s2.provider.as_str(), "claude");
    assert_eq!(s2.started_providers, Vec::<String>::new());
    assert_eq!(s3.started_providers, vec!["b"]);
    let tabs = store.load_agent_tabs().expect("tabs");
    let tab_b = tabs.iter().find(|t| t.id == "tab-b").expect("tab-b");
    assert_eq!(tab_b.provider.as_str(), "claude");
    drop(ws);
}

#[tokio::test]
async fn deleting_a_provider_prunes_its_started_providers_across_later_readdition() {
    let initial_toml = "[providers.b]\ncommand = \"sh\"\nresume_args = [\"--continue\"]\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "once-ran-b", "claude", vec!["b".into()]);
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut del = save_payload_from_get(&initial);
    del["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "b");
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &del).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    let s1 = store
        .load_sessions()
        .expect("sessions")
        .into_iter()
        .find(|s| s.id == "s1")
        .expect("s1");
    assert!(
        s1.started_providers.is_empty(),
        "deleting `b` must prune it from started_providers so a later provider named `b` does not falsely resume: {:?}",
        s1.started_providers
    );
}

#[tokio::test]
async fn put_providers_refuses_renaming_custom_provider_onto_builtin_name() {
    let initial_toml = "[providers.mytool]\ncommand = \"my-cli\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", vec!["mytool".into()]);
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut bad = save_payload_from_get(&initial);
    let arr = bad["providers"].as_array_mut().expect("providers");
    // Omit original `claude` and try to rename `mytool -> claude`.
    arr.retain(|p| p["name"] != "claude");
    for entry in arr.iter_mut() {
        if entry["name"] == "mytool" {
            entry["name"] = json!("claude");
            entry["renamed_from"] = json!("mytool");
        }
    }

    let (status, body) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "renaming custom provider onto built-in `claude` must be refused: {body}"
    );
    let msg = sentence(&body);
    assert!(
        msg.contains("mytool") && msg.contains("claude") && msg.ends_with('.'),
        "refusal should be a full sentence naming both providers: {msg}"
    );

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(
        find_provider(&after, "claude")["settings"]["command"],
        "claude"
    );
    assert_eq!(
        find_provider(&after, "mytool")["settings"]["command"],
        "my-cli"
    );
}

#[tokio::test]
async fn put_providers_returns_409_changed_or_422_before_423_locked_when_stale_or_refused() {
    let initial_toml = "[providers.existing]\ncommand = \"sh\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "driven-agent", "existing", Vec::new());
        },
        |engine| attach_live_cat(engine, "s1"),
    );

    let firefox_page = "00000000000000000000000000000031";
    let safari_page = "00000000000000000000000000000032";
    let (addr, ws) = serve_and_drive_s1(h.app.clone(), firefox_page).await;
    let client = reqwest::Client::new();

    // Browser B reads V1 before Browser A adds `newtool`.
    let v1: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .expect("GET v1")
        .json()
        .await
        .expect("parse v1");

    // Browser A adds `newtool` (moving version to V2) while still driving s1 on `existing`,
    // and we also test Browser B editing `claude` with V1 while `s1` (driven by Firefox) would
    // appear deleted in a malformed/stale save.
    let mut add_new = save_payload_from_get(&v1);
    add_new["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({ "name": "newtool", "settings": { "command": "sh" } }));
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", FIREFOX)
        .header("x-dux-page", firefox_page)
        .json(&add_new)
        .send()
        .await
        .expect("PUT add newtool");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    // Browser B submits an edit carrying stale version V1 (without `existing` too, simulating
    // another device having added a provider that it now drives). Must get 409 changed, NOT 423.
    let mut stale_save = save_payload_from_get(&v1);
    stale_save["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "existing");
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&stale_save)
        .send()
        .await
        .expect("PUT stale");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::CONFLICT,
        "stale-version save must return 409 changed instead of 423 Locked"
    );
    assert_eq!(
        resp.headers()[dux_core::answer::REASON_HEADER],
        "changed",
        "the reason is stated"
    );
    assert_eq!(
        resp.headers()[dux_core::answer::SUBJECT_HEADER],
        "set",
        "the changed thing is the provider set"
    );
    let body: Value = resp.json().await.expect("parse 409 json");
    assert_eq!(body["error"], "changed");

    // Malformed payload (`providers: []`) from Safari while Firefox drives s1 must return 400, NOT 423.
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&json!({ "providers": [] }))
        .send()
        .await
        .expect("PUT malformed");
    assert_eq!(
        resp.status(),
        reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        "a payload the save refuses must be refused as such instead of 423 Locked"
    );
    drop(ws);
}

#[tokio::test]
async fn ws_subscribe_launch_with_missing_provider_colliding_with_live_fallback_tab_is_fresh_and_loud()
 {
    let initial_toml = "\
[defaults]
provider = \"codex\"

[providers.codex]
command = \"sh\"
args = [\"-c\", \"exec cat\"]
resume_args = [\"--continue\"]
";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(
                store,
                repo,
                "s1",
                "collide-ws",
                "echo",
                vec!["codex".into()],
            );
            seed_tab(store, "tab-codex", "s1", "codex");
        },
        |engine| {
            let worktree = engine.sessions[0].directory().to_string();
            let pty = dux_core::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                Path::new(&worktree),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn live codex tab");
            engine
                .providers
                .insert(dux_core::ids::TabId::new("tab-codex"), pty);
        },
    );

    let addr = serve_app(h.app.clone()).await;
    let mut events_ws = connect_events_ws(addr).await;
    let _ = collect_status_frames(&mut events_ws, Duration::from_millis(250)).await;

    // Opening the PTY WebSocket on dormant slot tab s1 triggers `launch_agent`.
    let page = "00000000000000000000000000000041";
    let mut ws_req = format!("ws://{addr}/ws/sessions/s1/pty?page={page}")
        .into_client_request()
        .expect("ws req");
    ws_req
        .headers_mut()
        .insert("user-agent", FIREFOX.parse().expect("ua"));
    let (_pty_ws, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("connect pty ws");

    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(1200)).await;
    assert!(
        frames.iter().any(|f| {
            f["event"] == "status"
                && f["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("Started fresh codex session"))
        }),
        "colliding fallback launch must emit loud 'Started fresh codex session' toast, not quiet 'Resumed': {frames:?}"
    );
    drop(events_ws);
}

#[tokio::test]
async fn boot_with_multiple_missing_providers_preserves_every_warning_and_skips_unrelated_reload() {
    let initial_toml = "[defaults]\nprovider = \"gone-default\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "web", Some("gone-proj"));
            seed_session(store, repo, "s1", "broken-agent", "gone-agent", Vec::new());
            seed_tab(store, "tab-1", "s1", "gone-tab");
        },
        |_| {},
    );
    let addr = serve_app(h.app.clone()).await;
    // Let the engine actor drain startup worker events while watchers == 0.
    tokio::time::sleep(Duration::from_millis(250)).await;

    let mut events_ws = connect_events_ws(addr).await;
    let boot_frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    let boot_warnings: String = boot_frames
        .iter()
        .filter(|f| f["event"] == "status" && f["tone"] == "warning")
        .filter_map(|f| f["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for missing in ["gone-default", "gone-proj", "gone-agent", "gone-tab"] {
        assert!(
            boot_warnings.contains(missing) && boot_warnings.contains("claude"),
            "first browser connecting after unwatched boot must receive warning for {missing} -> claude, got: {boot_frames:?}"
        );
    }

    // Unrelated config edit (`[ui] copy_on_select = false`) + reload must NOT repeat warnings.
    std::fs::write(
        &h.paths.config_path,
        "[defaults]\nprovider = \"gone-default\"\n\n[ui]\ncopy_on_select = false\n",
    )
    .expect("write unrelated config edit");
    let client = reqwest::Client::new();
    let accepted = client
        .post(format!("http://{addr}/api/v1/config/reload?operation=1"))
        .json(&json!({}))
        .send()
        .await
        .expect("POST reload");
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    let op: Value = accepted.json().await.expect("parse reload op");
    let op_id = op["id"].as_str().expect("op id");
    let finished: Value = client
        .get(format!(
            "http://{addr}/api/v1/operations/{op_id}?wait_seconds=5"
        ))
        .send()
        .await
        .expect("GET reload op")
        .json()
        .await
        .expect("parse finished reload op");
    assert_eq!(finished["state"], "succeeded", "{finished}");

    let reload_frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    let repeated: Vec<&Value> = reload_frames
        .iter()
        .filter(|f| {
            f["event"] == "status"
                && f["tone"] == "warning"
                && f["message"].as_str().is_some_and(|m| {
                    m.contains("gone-default")
                        || m.contains("gone-proj")
                        || m.contains("gone-agent")
                        || m.contains("gone-tab")
                })
        })
        .collect();
    assert!(
        repeated.is_empty(),
        "unrelated reload must not repeat missing-provider warnings: {repeated:?}"
    );
    drop(events_ws);
}

#[tokio::test]
async fn config_providers_route_keeps_unset_optional_fields_null_while_form_route_normalizes() {
    let initial_toml = "[providers.mytool]\ncommand = \"my-cli\"\n";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});

    let (status, cli_listing) = get_json(&h.app, "/api/v1/config/providers").await;
    assert_eq!(status, StatusCode::OK);
    let cli_mytool = cli_listing
        .as_array()
        .expect("array")
        .iter()
        .find(|p| p["name"] == "mytool")
        .expect("mytool in /api/v1/config/providers");
    assert_eq!(cli_mytool["settings"]["resume_args"], Value::Null);
    assert_eq!(
        cli_mytool["settings"]["resume_wait_timeout_ms"],
        Value::Null
    );
    assert_eq!(cli_mytool["settings"]["web_dragdrop_paste"], Value::Null);
    let cli_claude = cli_listing
        .as_array()
        .expect("array")
        .iter()
        .find(|p| p["name"] == "claude")
        .expect("claude in /api/v1/config/providers");
    assert_eq!(
        cli_claude["settings"]["resume_wait_timeout_ms"],
        Value::Null
    );

    // Meanwhile the browser form endpoint keeps its normalized effective values.
    let (status, form_view) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK);
    let form_mytool = find_provider(&form_view, "mytool");
    assert_eq!(form_mytool["settings"]["resume_args"], json!([]));
    assert_eq!(form_mytool["settings"]["resume_wait_timeout_ms"], json!(0));
    assert_eq!(form_mytool["settings"]["web_dragdrop_paste"], json!("bare"));
}

#[tokio::test]
async fn put_providers_repairs_broken_default_provider_to_claude_alone_and_with_other_edits() {
    // Case A: repairing broken default to `claude` alone (no other provider edits).
    let h1 = harness_with("[defaults]\nprovider = \"ghost\"\n", |_, _| {}, |_| {});
    let (_, initial1) = get_json(&h1.app, "/api/v1/providers").await;
    assert_eq!(initial1["default_provider"], "claude");
    let mut repair_alone = save_payload_from_get(&initial1);
    repair_alone["default_provider"] = json!("claude");

    let (status, reply1) = put_json(&h1.app, "/api/v1/providers", &repair_alone).await;
    assert_eq!(status, StatusCode::OK, "{reply1}");
    assert_ne!(
        reply1["message"], "Provider settings unchanged.",
        "saving claude over a broken default on disk must write the repair: {reply1}"
    );
    let raw1 = std::fs::read_to_string(&h1.paths.config_path).expect("read config.toml");
    assert!(
        raw1.contains("provider = \"claude\"") && !raw1.contains("\"ghost\""),
        "config.toml must replace broken default with claude:\n{raw1}"
    );
    let reloaded1 = dux_core::config::load_config(&h1.paths).expect("reload repaired config");
    assert_eq!(reloaded1.missing_default_provider.as_deref(), None);

    // Case B: unrelated save leaves broken default untouched, then a provider save adding
    // another provider with default_provider = "claude" repairs disk.
    let h2 = harness_with("[defaults]\nprovider = \"ghost\"\n", |_, _| {}, |_| {});
    let resp = h2
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/ui/toggle-copy-on-select")
                .body(Body::empty())
                .expect("toggle req"),
        )
        .await
        .expect("toggle");
    assert_eq!(resp.status(), StatusCode::OK);
    // Allow lazy write (if any) to flush or inspect after eager write; wait briefly.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let after_unrelated =
        std::fs::read_to_string(&h2.paths.config_path).expect("read after unrelated");
    assert!(
        after_unrelated.contains("\"ghost\""),
        "an unrelated save must not overwrite a load-corrected default on disk:\n{after_unrelated}"
    );

    let (_, initial2) = get_json(&h2.app, "/api/v1/providers").await;
    let mut repair_with_edit = save_payload_from_get(&initial2);
    repair_with_edit["default_provider"] = json!("claude");
    repair_with_edit["providers"]
        .as_array_mut()
        .expect("providers")
        .push(json!({ "name": "extra", "settings": { "command": "true" } }));
    let (status, reply2) = put_json(&h2.app, "/api/v1/providers", &repair_with_edit).await;
    assert_eq!(status, StatusCode::OK, "{reply2}");
    let raw2 = std::fs::read_to_string(&h2.paths.config_path).expect("read repaired config");
    assert!(
        raw2.contains("provider = \"claude\"") && !raw2.contains("\"ghost\""),
        "provider save with another edit must also repair broken default on disk:\n{raw2}"
    );
}

#[tokio::test]
async fn put_providers_persists_reordered_providers_and_preserves_comments() {
    let initial_toml = "\
# alpha comment
[providers.alpha]
command = \"sh\"

# beta comment
[providers.beta]
command = \"true\"
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let old_version = initial["version"].as_str().expect("version").to_string();

    let mut reordered = save_payload_from_get(&initial);
    let arr = reordered["providers"].as_array_mut().expect("providers");
    let pos_alpha = arr
        .iter()
        .position(|p| p["name"] == "alpha")
        .expect("alpha");
    let pos_beta = arr.iter().position(|p| p["name"] == "beta").expect("beta");
    arr.swap(pos_alpha, pos_beta);
    let pos_claude = arr
        .iter()
        .position(|p| p["name"] == "claude")
        .expect("claude");
    let pos_codex = arr
        .iter()
        .position(|p| p["name"] == "codex")
        .expect("codex");
    arr.swap(pos_claude, pos_codex);

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &reordered).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_ne!(
        reply["message"], "Provider settings unchanged.",
        "reordering providers must not be ignored as unchanged: {reply}"
    );
    assert_ne!(
        reply["version"].as_str(),
        Some(old_version.as_str()),
        "reordering must advance version token"
    );

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    let names: Vec<&str> = after["providers"]
        .as_array()
        .expect("providers")
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    let idx = |name: &str| names.iter().position(|n| *n == name).expect(name);
    assert!(
        idx("beta") < idx("alpha") && idx("codex") < idx("claude"),
        "GET /api/v1/providers must reflect the new order: {names:?}"
    );

    let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config.toml");
    assert!(
        raw.contains("# alpha comment") && raw.contains("# beta comment"),
        "comments must survive provider reorder:\n{raw}"
    );
    let reloaded = dux_core::config::load_config(&h.paths).expect("reload config");
    let disk_names: Vec<&str> = reloaded
        .providers
        .commands
        .keys()
        .map(String::as_str)
        .collect();
    let disk_idx = |name: &str| disk_names.iter().position(|n| *n == name).expect(name);
    assert!(
        disk_idx("beta") < disk_idx("alpha") && disk_idx("codex") < disk_idx("claude"),
        "reloaded config.toml must preserve the new order: {disk_names:?}\n{raw}"
    );
}

#[tokio::test]
async fn put_providers_refuses_resume_wait_timeout_above_i64_max_without_corrupting_config() {
    let h = harness_with("[providers.mytool]\ncommand = \"sh\"\n", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;

    let max_i64 = u64::try_from(i64::MAX).expect("i64::MAX fits u64");
    for bad_timeout in [max_i64 + 1, u64::MAX] {
        let mut payload = save_payload_from_get(&initial);
        for entry in payload["providers"].as_array_mut().expect("providers") {
            if entry["name"] == "mytool" {
                entry["settings"]["resume_wait_timeout_ms"] = json!(bad_timeout);
            }
        }
        let (status, body) = put_json(&h.app, "/api/v1/providers", &payload).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "timeout {bad_timeout} above i64::MAX must be refused: {body}"
        );
        let msg = sentence(&body);
        assert!(
            msg.contains("mytool") && msg.ends_with('.'),
            "refusal should be a full sentence naming the provider: {msg}"
        );
    }

    let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config.toml");
    assert!(
        !raw.contains("resume_wait_timeout_ms = -"),
        "config.toml must not contain a negative timeout:\n{raw}"
    );
    dux_core::config::load_config(&h.paths).expect("config.toml must remain loadable");
}

#[tokio::test]
async fn put_providers_sqlite_failure_returns_500_full_sentence_and_preserves_config_comments() {
    let initial_toml = "\
# keep top comment
[providers.mytool]
# keep inside removed block
command = \"sh\"
";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", vec!["mytool".into()]);
        },
        |_| {},
    );
    // Inject a deterministic SQLite write failure via a trigger on agent_sessions.
    {
        let conn = rusqlite::Connection::open(&h.paths.sessions_db_path).expect("open raw db");
        conn.execute_batch(
            "CREATE TRIGGER fail_session_update BEFORE UPDATE ON agent_sessions \
             BEGIN SELECT RAISE(ABORT, 'simulated db fault'); END;",
        )
        .expect("install failing trigger");
    }

    let before_raw = std::fs::read_to_string(&h.paths.config_path).expect("read config before");
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut del = save_payload_from_get(&initial);
    del["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");

    let (status, body) = put_json(&h.app, "/api/v1/providers", &del).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "SQLite failure must return 500 Internal Server Error, got {status}: {body}"
    );
    assert_eq!(body["error"], "failed", "{body}");
    let msg = sentence(&body);
    assert!(
        msg.chars().next().is_some_and(char::is_uppercase)
            && msg.ends_with('.')
            && msg.contains("simulated db fault"),
        "persistence error must be a full sentence including the SQLite cause: {msg}"
    );

    let after_raw = std::fs::read_to_string(&h.paths.config_path).expect("read config after");
    assert_eq!(
        after_raw, before_raw,
        "failed SQLite write must leave config.toml and its block comments untouched"
    );
    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(
        find_provider(&after, "mytool")["usage"]["agents"][0]["id"],
        "s1"
    );
}

#[tokio::test]
async fn put_providers_config_write_failure_returns_500_full_sentence_and_rolls_back_sqlite() {
    let initial_toml = "[providers.mytool]\ncommand = \"sh\"\n";
    let h = harness_with(
        initial_toml,
        |store, repo| {
            seed_project(store, repo, "api", Some("mytool"));
            seed_session(store, repo, "s1", "alpha", "mytool", vec!["mytool".into()]);
        },
        |engine| {
            engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        },
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut del = save_payload_from_get(&initial);
    del["providers"]
        .as_array_mut()
        .expect("providers")
        .retain(|p| p["name"] != "mytool");

    let (status, body) = put_json(&h.app, "/api/v1/providers", &del).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "config write failure must return 500 Internal Server Error, got {status}: {body}"
    );
    assert_eq!(body["error"], "failed", "{body}");
    let msg = sentence(&body);
    assert!(
        msg.chars().next().is_some_and(char::is_uppercase) && msg.ends_with('.'),
        "config write error must be a full sentence: {msg}"
    );

    // SQLite must still have `mytool` on both project and session (rolled back cleanly).
    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some("mytool")
    );
    assert_eq!(
        store.load_sessions().expect("sessions")[0]
            .provider
            .as_str(),
        "mytool"
    );
}

fn assert_busy_refusal(status: StatusCode, body: &Value, failure: Option<&str>, what: &str) {
    assert_eq!(status, StatusCode::CONFLICT, "{what}: {body}");
    assert_eq!(
        failure,
        Some(dux_core::answer::Reason::InTheWay.token()),
        "{what}: a program reads that the change was in the way"
    );
    assert_eq!(body["error"], "in-the-way", "{what}: {body}");
    let msg = sentence(body);
    assert_eq!(
        msg,
        "dux is in the middle of another change to an agent, a tab or a project, so the provider \
         settings were not saved. Nothing was lost: save again in a moment.",
        "{what}: the refusal must be the busy sentence"
    );
}

/// A save that renames or deletes a provider is refused with one busy sentence
/// while anything changes an agent, a tab or a project, whichever provider that
/// involves, and writes nothing; a save that only edits a provider goes ahead.
#[tokio::test]
async fn put_providers_refuses_a_rename_or_delete_while_agent_tab_or_project_work_is_in_flight() {
    use dux_core::engine::InFlightKey;
    use dux_core::operations::{Hold, OperationKind};
    type Busy = fn(&mut dux_core::engine::Engine);
    let toml = "[providers.mytool]\ncommand = \"sh\"\n";
    let cases: [(&str, Busy); 4] = [
        ("a launch of a tab using another provider", |engine| {
            engine.mark_in_flight(InFlightKey::AgentLaunch(dux_core::ids::TabId::new(
                "unrelated-slot",
            )));
        }),
        ("an agent being created", |engine| {
            engine.mark_in_flight(InFlightKey::CreateAgent);
        }),
        ("a followed project removal", |engine| {
            engine.open_operation("op-remove", OperationKind::ProjectRemove);
            engine
                .operations
                .admit(
                    Some("op-remove"),
                    &[],
                    &[Hold::exclusive(InFlightKey::Project("p-other".to_string()))],
                )
                .expect("hold the project");
        }),
        ("a followed tab close", |engine| {
            engine.open_operation("op-close", OperationKind::TabClose);
            engine
                .operations
                .admit(
                    Some("op-close"),
                    &[],
                    &[Hold::exclusive(InFlightKey::Tab(
                        dux_core::ids::TabId::new("t-other"),
                    ))],
                )
                .expect("hold the tab");
        }),
    ];
    for (what, make_busy) in cases {
        let h = harness_with(
            toml,
            |store, repo| {
                seed_project(store, repo, "api", Some("mytool"));
                seed_session(store, repo, "s1", "agent-one", "mytool", Vec::new());
            },
            make_busy,
        );
        let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
        let mut rename = save_payload_from_get(&initial);
        for entry in rename["providers"].as_array_mut().expect("providers") {
            if entry["name"] == "mytool" {
                entry["name"] = json!("mytool_v2");
                entry["renamed_from"] = json!("mytool");
            }
        }
        let (status, body, _, failure) =
            put_json_stated(&h.app, "/api/v1/providers", &rename).await;
        assert_busy_refusal(status, &body, failure.as_deref(), what);

        let mut delete = save_payload_from_get(&initial);
        delete["providers"]
            .as_array_mut()
            .expect("providers")
            .retain(|p| p["name"] != "mytool");
        let (status, body, _, failure) =
            put_json_stated(&h.app, "/api/v1/providers", &delete).await;
        assert_busy_refusal(status, &body, failure.as_deref(), what);
        let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config");
        assert!(raw.contains("[providers.mytool]"), "{what}: {raw}");

        let mut edit = save_payload_from_get(&initial);
        for entry in edit["providers"].as_array_mut().expect("providers") {
            if entry["name"] == "mytool" {
                entry["settings"]["args"] = json!(["--verbose"]);
            }
        }
        let (status, body) = put_json(&h.app, "/api/v1/providers", &edit).await;
        assert_eq!(status, StatusCode::OK, "{what}: an edit goes ahead: {body}");
    }
}

/// A save while the configuration reloads is refused with its own sentence,
/// stated as in the way so a program knows to try again shortly.
#[tokio::test]
async fn put_providers_while_the_configuration_reloads_is_stated_as_in_the_way() {
    let h = harness_with(
        "[providers.mytool]\ncommand = \"sh\"\n",
        |_, _| {},
        |engine| engine.reloading = true,
    );
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let (status, body, _, failure) = put_json_stated(
        &h.app,
        "/api/v1/providers",
        &save_payload_from_get(&initial),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        sentence(&body),
        "Configuration is reloading right now, so providers were not saved. Wait for the reload \
         to finish and try again."
    );
    assert_eq!(
        failure.as_deref(),
        Some(dux_core::answer::Reason::InTheWay.token())
    );
}

async fn patch_json(app: &axum::Router, uri: &str, payload: &Value) -> (StatusCode, Value) {
    let body = serde_json::to_vec(payload).expect("serialize PATCH body");
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .expect("build PATCH request"),
        )
        .await
        .expect("execute PATCH");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read PATCH body");
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

#[tokio::test]
async fn settings_patch_repairs_a_broken_default_to_claude_and_withdraws_its_warning() {
    let h = harness_with("[defaults]\nprovider = \"ghost\"\n", |_, _| {}, |_| {});
    let addr = serve_app(h.app.clone()).await;
    let mut events_ws = connect_events_ws(addr).await;
    let _ = collect_status_frames(&mut events_ws, Duration::from_millis(300)).await;

    let (status, reply) = patch_json(
        &h.app,
        "/api/v1/config/settings",
        &json!({ "defaults": { "provider": "claude" } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config.toml");
    assert!(
        raw.contains("provider = \"claude\"") && !raw.contains("\"ghost\""),
        "choosing claude in Preferences must repair the broken default on disk:\n{raw}"
    );
    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    assert!(
        frames
            .iter()
            .any(|f| f["event"] == "status_cleared" && f["key"] == "missing-providers"),
        "repairing the default must withdraw the missing-provider warning: {frames:?}"
    );
}

async fn reload_config_and_wait(addr: SocketAddr) {
    let client = reqwest::Client::new();
    let accepted = client
        .post(format!("http://{addr}/api/v1/config/reload?operation=1"))
        .json(&json!({}))
        .send()
        .await
        .expect("POST reload");
    assert_eq!(accepted.status(), reqwest::StatusCode::ACCEPTED);
    let op: Value = accepted.json().await.expect("parse reload op");
    let op_id = op["id"].as_str().expect("op id");
    let finished: Value = client
        .get(format!(
            "http://{addr}/api/v1/operations/{op_id}?wait_seconds=5"
        ))
        .send()
        .await
        .expect("GET reload op")
        .json()
        .await
        .expect("parse finished reload op");
    assert_eq!(finished["state"], "succeeded", "{finished}");
}

fn warning_text(frames: &[Value]) -> String {
    frames
        .iter()
        .filter(|f| f["event"] == "status" && f["tone"] == "warning")
        .filter_map(|f| f["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn missing_provider_warnings_raised_at_boot_and_a_later_reload_all_reach_a_late_browser() {
    let h = harness_with(
        "[providers.mytool]\ncommand = \"true\"\n",
        |store, repo| {
            seed_project(store, repo, "web", None);
            seed_session(store, repo, "s1", "broken-agent", "gone-agent", Vec::new());
            seed_tab(store, "tab-1", "s1", "mytool");
        },
        |_| {},
    );
    let addr = serve_app(h.app.clone()).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    std::fs::write(&h.paths.config_path, "[defaults]\nprovider = \"claude\"\n")
        .expect("remove mytool");
    reload_config_and_wait(addr).await;

    let mut events_ws = connect_events_ws(addr).await;
    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    let warnings = warning_text(&frames);
    for missing in ["gone-agent", "mytool"] {
        assert!(
            warnings.contains(missing),
            "a browser connecting after boot and a reload must be told about {missing}: {frames:?}"
        );
    }
}

#[tokio::test]
async fn saving_a_new_default_updates_rather_than_withdraws_a_standing_missing_provider_warning() {
    let h = harness_with(
        "[defaults]\nprovider = \"claude\"\n",
        |store, repo| {
            seed_project(store, repo, "web", None);
            seed_session(store, repo, "s1", "broken-agent", "ghost", Vec::new());
        },
        |_| {},
    );
    let addr = serve_app(h.app.clone()).await;
    let mut events_ws = connect_events_ws(addr).await;
    let _ = collect_status_frames(&mut events_ws, Duration::from_millis(300)).await;

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut save = save_payload_from_get(&initial);
    save["default_provider"] = json!("codex");
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &save).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let frames = collect_status_frames(&mut events_ws, Duration::from_millis(400)).await;
    assert!(
        !frames
            .iter()
            .any(|f| f["event"] == "status_cleared" && f["key"] == "missing-providers"),
        "ghost is still missing, so its warning must not be withdrawn: {frames:?}"
    );
    let warnings = warning_text(&frames);
    assert!(
        warnings.contains("ghost") && warnings.contains("codex"),
        "the warning must now name the new fallback: {frames:?}"
    );
}

fn provider_header_order(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(|line| line.trim().strip_prefix("[providers."))
        .filter_map(|rest| rest.strip_suffix(']'))
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn renaming_in_place_or_adding_before_the_end_keeps_the_position_in_config_toml() {
    let initial_toml = "\
[providers.alpha]
command = \"sh\"

[providers.beta]
command = \"true\"
";
    let h = harness_with(initial_toml, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut rename = save_payload_from_get(&initial);
    for entry in rename["providers"].as_array_mut().expect("providers") {
        if entry["name"] == "alpha" {
            entry["name"] = json!("alpha2");
            entry["renamed_from"] = json!("alpha");
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &rename).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    let order = provider_header_order(&raw);
    let at = |name: &str| order.iter().position(|n| n == name);
    assert!(
        at("alpha2") < at("beta"),
        "a provider renamed in place must keep its slot:\n{raw}"
    );

    let (_, after_rename) = get_json(&h.app, "/api/v1/providers").await;
    let mut add = save_payload_from_get(&after_rename);
    add["providers"].as_array_mut().expect("providers").insert(
        0,
        json!({ "name": "aider", "settings": { "command": "aider" } }),
    );
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &add).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let raw = std::fs::read_to_string(&h.paths.config_path).expect("read config");
    let order = provider_header_order(&raw);
    let at = |name: &str| order.iter().position(|n| n == name);
    assert!(
        at("aider").is_some() && at("aider") < at("alpha2"),
        "a provider added at the top must be written at the top:\n{raw}"
    );
    let reloaded = dux_core::config::load_config(&h.paths).expect("reload");
    let names: Vec<&String> = reloaded.providers.commands.keys().collect();
    assert_eq!(names.first().map(|n| n.as_str()), Some("aider"), "{raw}");
}

const REUSE_TOML: &str = "\
[providers.a]
command = \"sh\"

[providers.b]
command = \"true\"
args = [\"--old-b\"]
resume_args = [\"--continue\"]
";

fn seed_b_user(store: &SessionStore, repo: &Path) {
    seed_project(store, repo, "api", Some("b"));
    seed_session(store, repo, "s1", "b-agent", "b", vec!["b".into()]);
    seed_tab(store, "tab-1", "s1", "b");
}

/// What used the old `b` moved to the default for new agents, its history went,
/// and the reply says so.
fn assert_old_b_users_moved(h: &TestHarness, reply: &Value) {
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("moved") && message.contains("claude"),
        "the reply must say what moved: {reply}"
    );
    let store = SessionStore::open(&h.paths.sessions_db_path).expect("open store");
    let session = store.load_sessions().expect("sessions").remove(0);
    assert_eq!(session.provider.as_str(), "claude");
    assert!(
        !session.started_providers.iter().any(|p| p == "b"),
        "the old b's conversation history must not carry over to the new b: {:?}",
        session.started_providers
    );
    let tabs = store.load_agent_tabs().expect("tabs");
    assert_eq!(tabs[0].provider.as_str(), "claude");
    assert_eq!(
        store.load_projects().expect("projects")[0]
            .default_provider
            .as_deref(),
        Some("claude")
    );
}

#[tokio::test]
async fn deleting_b_and_renaming_a_to_b_moves_the_old_b_users() {
    let h = harness_with(REUSE_TOML, seed_b_user, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut save = save_payload_from_get(&initial);
    let providers = save["providers"].as_array_mut().expect("providers");
    providers.retain(|p| p["name"] != "b");
    for entry in providers.iter_mut() {
        if entry["name"] == "a" {
            entry["name"] = json!("b");
            entry["renamed_from"] = json!("a");
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &save).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_old_b_users_moved(&h, &reply);
}

#[tokio::test]
async fn deleting_b_and_adding_a_new_b_moves_the_old_b_users() {
    let h = harness_with(REUSE_TOML, seed_b_user, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut save = save_payload_from_get(&initial);
    let providers = save["providers"].as_array_mut().expect("providers");
    providers.retain(|p| p["name"] != "b");
    providers.push(json!({ "name": "b", "is_new": true, "settings": { "command": "new-b" } }));
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &save).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_old_b_users_moved(&h, &reply);
    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(find_provider(&after, "b")["settings"]["command"], "new-b");
}

#[tokio::test]
async fn duplicating_b_deleting_b_and_renaming_the_copy_to_b_moves_the_old_b_users() {
    let h = harness_with(REUSE_TOML, seed_b_user, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let old_b_settings = find_provider(&initial, "b")["settings"].clone();
    let mut save = save_payload_from_get(&initial);
    let providers = save["providers"].as_array_mut().expect("providers");
    providers.retain(|p| p["name"] != "b");
    providers.push(json!({ "name": "b", "is_new": true, "settings": old_b_settings }));
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &save).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_old_b_users_moved(&h, &reply);
}

#[tokio::test]
async fn replacing_b_with_a_new_b_respects_the_row_driver_guard() {
    let h = harness_with(
        REUSE_TOML,
        |store, repo| {
            seed_project(store, repo, "api", None);
            seed_session(store, repo, "s1", "driven-agent", "b", Vec::new());
        },
        |engine| attach_live_cat(engine, "s1"),
    );
    let (addr, ws) = serve_and_drive_s1(h.app.clone(), "00000000000000000000000000000001").await;
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut save = save_payload_from_get(&initial);
    let providers = save["providers"].as_array_mut().expect("providers");
    providers.retain(|p| p["name"] != "b");
    providers.push(json!({ "name": "b", "is_new": true, "settings": { "command": "new-b" } }));
    let resp = reqwest::Client::new()
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", "00000000000000000000000000000002")
        .json(&save)
        .send()
        .await
        .expect("PUT replace b");
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);
    drop(ws);
}

#[tokio::test]
async fn a_new_entry_cannot_take_a_built_in_name_or_also_be_a_rename() {
    let h = harness_with(REUSE_TOML, |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    for bad in [
        json!({ "name": "claude", "is_new": true, "settings": { "command": "x" } }),
        json!({ "name": "c", "is_new": true, "renamed_from": "a", "settings": { "command": "x" } }),
    ] {
        let mut save = save_payload_from_get(&initial);
        let providers = save["providers"].as_array_mut().expect("providers");
        if bad["name"] == "claude" {
            providers.retain(|p| p["name"] != "claude");
        } else {
            providers.retain(|p| p["name"] != "a");
        }
        providers.push(bad);
        let (status, body) = put_json(&h.app, "/api/v1/providers", &save).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let msg = sentence(&body);
        assert!(
            msg.chars().next().is_some_and(char::is_uppercase) && msg.ends_with('.'),
            "{msg}"
        );
    }
}
