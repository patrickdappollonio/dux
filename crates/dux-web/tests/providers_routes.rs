//! Integration tests for `GET /api/v1/providers` and `PUT /api/v1/providers`.

use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use dux_core::config::{DuxPaths, ProjectConfig, ProviderCommandConfig};
use dux_core::model::{
    AgentSession, AgentTab, AgentWorkspace, BranchProvenance, ManagedWorkspace, ProviderKind,
    SessionStatus,
};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::engine_actor::spawn_engine_thread;
use dux_web::server::router;
use serde_json::Value;
use tower::ServiceExt;

struct TestHarness {
    app: axum::Router,
    paths: DuxPaths,
    _tmp: dux_core::test_scratch::ScratchDir,
}

fn init_git_repo(dir: &std::path::Path) {
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(dir.join("f.txt"), "hello\n").unwrap();
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
}

fn harness_with(
    config_toml: &str,
    seed_store: impl FnOnce(&SessionStore, &std::path::Path),
    tweak_engine: impl FnOnce(&mut dux_core::engine::Engine),
) -> TestHarness {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let paths = DuxPaths {
        root: root.clone(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    std::fs::write(&paths.config_path, config_toml).unwrap();

    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        seed_store(&store, &repo);
    }

    let mut engine = bootstrap_engine(&paths).expect("bootstrap engine");
    tweak_engine(&mut engine);
    let (handle, _join) = spawn_engine_thread(engine);
    let app = router(handle);
    TestHarness {
        app,
        paths,
        _tmp: tmp,
    }
}

async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

async fn put_json(app: &axum::Router, uri: &str, payload: &Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(payload).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

fn save_payload_from_get(view: &Value) -> Value {
    let entries: Vec<Value> = view["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p["name"],
                "settings": p["settings"],
            })
        })
        .collect();
    serde_json::json!({
        "providers": entries,
        "default_provider": view["default_provider"],
        "version": view["version"],
    })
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
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: Some("mytool".to_string()),
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("mytool"),
                    title: Some("alpha".to_string()),
                    started_providers: Vec::new(),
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
                        branch_name: "feat/alpha".to_string(),
                        initial_branch: "feat/alpha".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
            store
                .insert_agent_tab(&AgentTab {
                    id: "tab-1".to_string(),
                    session_id: "s1".to_string(),
                    provider: ProviderKind::new("mytool"),
                    sort_order: 1,
                    created_at: now,
                })
                .unwrap();
        },
        |_engine| {},
    );

    // Edit config.toml on disk without reloading: GET /api/v1/providers must
    // still reflect the running engine's config.
    std::fs::write(
        &h.paths.config_path,
        "[defaults]\nprovider = \"claude\"\n\n[providers.diskonly]\ncommand = \"true\"\n",
    )
    .unwrap();

    let (status, body) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (boot_status, boot) = get_json(&h.app, "/api/v1/bootstrap").await;
    assert_eq!(boot_status, StatusCode::OK);
    assert_eq!(body["default_provider"], "codex");
    assert_eq!(body["version"], boot["providers_version"]);
    assert!(
        !body["version"].as_str().unwrap_or_default().is_empty(),
        "version token should be non-empty"
    );

    let list = body["providers"].as_array().expect("providers array");
    let find = |name: &str| {
        list.iter()
            .find(|p| p["name"] == name)
            .unwrap_or_else(|| panic!("missing provider {name} in {body}"))
    };
    assert!(
        list.iter().all(|p| p["name"] != "diskonly"),
        "must reflect running config, not un-reloaded disk file: {body}"
    );

    let claude = find("claude");
    assert_eq!(claude["built_in"], true);
    assert_eq!(claude["settings"], claude["shipped"]);
    assert_eq!(claude["settings"]["resume_wait_timeout_ms"], 0);
    assert_eq!(claude["settings"]["web_dragdrop_paste"], "bare");

    let codex = find("codex");
    assert_eq!(codex["built_in"], true);
    assert_eq!(codex["settings"], codex["shipped"]);
    assert_eq!(codex["settings"]["web_dragdrop_paste"], "single_quoted");
    assert_eq!(codex["usage"]["is_default"], true);
    assert_eq!(codex["usage"]["projects"].as_array().unwrap().len(), 0);

    let opencode = find("opencode");
    assert_eq!(opencode["settings"]["resume_wait_timeout_ms"], 3000);
    assert_eq!(opencode["settings"], opencode["shipped"]);

    let copilot = find("copilot");
    assert_eq!(copilot["settings"]["resume_args"], serde_json::json!([]));
    assert_eq!(copilot["settings"], copilot["shipped"]);

    let mytool = find("mytool");
    assert_eq!(mytool["built_in"], false);
    assert!(mytool["shipped"].is_null());
    assert_eq!(mytool["settings"]["command"], "sh");
    assert_eq!(
        mytool["settings"]["args"],
        serde_json::json!(["-c", "exec cat"])
    );
    assert_eq!(mytool["settings"]["resume_args"], serde_json::json!([]));
    assert_eq!(mytool["settings"]["resume_wait_timeout_ms"], 0);
    assert!(mytool["settings"]["install_hint"].is_null());
    assert!(mytool["settings"]["forward_scroll"].is_null());
    assert_eq!(mytool["settings"]["web_dragdrop_paste"], "bare");
    assert_eq!(mytool["usage"]["is_default"], false);
    assert_eq!(
        mytool["usage"]["projects"],
        serde_json::json!([{ "id": "p1", "name": "api" }])
    );
    assert_eq!(
        mytool["usage"]["agents"],
        serde_json::json!([{ "id": "s1", "name": "alpha", "running": false }])
    );
    assert_eq!(
        mytool["usage"]["tabs"],
        serde_json::json!([{ "id": "tab-1", "session_id": "s1", "agent_name": "alpha", "running": false }])
    );
}

#[tokio::test]
async fn get_providers_usage_reports_configured_provider_even_when_live_tab_is_pinned() {
    let initial_toml = r#"
[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("claude"),
                    title: Some("pinned-agent".to_string()),
                    started_providers: Vec::new(),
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
                        branch_name: "feat/pin".to_string(),
                        initial_branch: "feat/pin".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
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
            let worktree = engine.sessions[0].directory().to_string();
            let pty = dux_core::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                std::path::Path::new(&worktree),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn cat pty");
            let slot_id = engine.sessions[0].slot_tab_id().to_owned();
            engine.providers.insert(slot_id, pty);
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
    let list = body["providers"].as_array().unwrap();
    let claude = list.iter().find(|p| p["name"] == "claude").unwrap();
    let mytool = list.iter().find(|p| p["name"] == "mytool").unwrap();

    // Even though the live PTY is pinned to `claude`, the configured provider
    // that will move on delete/rename is `mytool`.
    assert_eq!(claude["usage"]["agents"], serde_json::json!([]));
    assert_eq!(
        mytool["usage"]["agents"],
        serde_json::json!([{ "id": "s1", "name": "pinned-agent", "running": true }])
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
    let (status, initial) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK);
    let old_version = initial["version"].as_str().unwrap().to_string();

    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().unwrap() {
        if entry["name"] == "claude" {
            entry["settings"]["args"] = serde_json::json!(["--fast"]);
        }
    }
    payload["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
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
    assert!(
        reply["message"].as_str().is_some_and(|m| m.ends_with('.')),
        "reply message should be a full sentence: {reply}"
    );

    let (status, after) = get_json(&h.app, "/api/v1/providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["version"], new_version);
    let list = after["providers"].as_array().unwrap();
    let aider = list
        .iter()
        .find(|p| p["name"] == "aider")
        .expect("aider added");
    assert_eq!(aider["built_in"], false);
    assert_eq!(aider["settings"]["command"], "sh");
    assert_eq!(
        aider["settings"]["resume_args"],
        serde_json::json!(["--restore-chat-history"])
    );
    assert_eq!(aider["settings"]["resume_wait_timeout_ms"], 1500);
    assert_eq!(aider["settings"]["install_hint"], "pip install aider-chat");
    assert_eq!(aider["settings"]["forward_scroll"], true);
    assert_eq!(aider["settings"]["web_dragdrop_paste"], "double_quoted");
    let claude = list.iter().find(|p| p["name"] == "claude").unwrap();
    assert_eq!(claude["settings"]["args"], serde_json::json!(["--fast"]));

    let disk = std::fs::read_to_string(&h.paths.config_path).unwrap();
    assert!(disk.contains("# top comment"), "{disk}");
    assert!(disk.contains("# custom provider comment"), "{disk}");
    assert!(disk.contains("# keep inline"), "{disk}");
    assert!(disk.contains("left_width_pct = 25"), "{disk}");
    assert!(disk.contains("[providers.aider]"), "{disk}");

    let reloaded = dux_core::config::load_config(&h.paths).expect("reloads cleanly");
    assert!(reloaded.providers.commands.contains_key("aider"));
    assert_eq!(
        reloaded.providers.commands["claude"].args,
        vec!["--fast".to_string()]
    );
}

#[tokio::test]
async fn put_providers_edits_builtin_overrides_and_puts_back_shipped_values_surviving_reload() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().unwrap() {
        match entry["name"].as_str().unwrap() {
            "claude" => entry["settings"]["resume_args"] = serde_json::json!([]),
            "opencode" => entry["settings"]["resume_wait_timeout_ms"] = serde_json::json!(0),
            "codex" => entry["settings"]["web_dragdrop_paste"] = serde_json::json!("bare"),
            _ => {}
        }
    }

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let reloaded = dux_core::config::load_config_for_reload(&h.paths).expect("reload");
    assert_eq!(
        reloaded.providers.commands["claude"].resume_args,
        Some(Vec::new()),
        "disabling resume_args on built-in claude must survive reload"
    );
    assert_eq!(
        reloaded.providers.commands["opencode"].resume_wait_timeout_ms,
        Some(0),
        "disabling resume_wait_timeout_ms on built-in opencode must survive reload"
    );
    assert_eq!(
        reloaded.providers.commands["codex"]
            .web_dragdrop_paste
            .as_deref(),
        Some("bare"),
        "overriding web_dragdrop_paste on built-in codex must survive reload"
    );

    // Put back the shipped values for every built-in provider.
    let (_, edited) = get_json(&h.app, "/api/v1/providers").await;
    let mut restore = save_payload_from_get(&edited);
    for (entry, view) in restore["providers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(edited["providers"].as_array().unwrap())
    {
        if view["built_in"] == true {
            entry["settings"] = view["shipped"].clone();
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &restore).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let (_, restored) = get_json(&h.app, "/api/v1/providers").await;
    for p in restored["providers"].as_array().unwrap() {
        if p["built_in"] == true {
            assert_eq!(p["settings"], p["shipped"], "provider {}", p["name"]);
        }
    }
}

#[tokio::test]
async fn put_providers_rejects_stale_version_with_409_changed_and_writes_nothing() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let stale_version = initial["version"].clone();

    let mut first = save_payload_from_get(&initial);
    first["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "firsttool",
            "settings": { "command": "true" }
        }));
    let (status, _) = put_json(&h.app, "/api/v1/providers", &first).await;
    assert_eq!(status, StatusCode::OK);
    let disk_after_first = std::fs::read_to_string(&h.paths.config_path).unwrap();

    let mut second = save_payload_from_get(&initial);
    second["version"] = stale_version;
    second["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "secondtool",
            "settings": { "command": "true" }
        }));
    let (status, body) = put_json(&h.app, "/api/v1/providers", &second).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "changed");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("changed") && m.ends_with('.')),
        "{body}"
    );
    assert_eq!(
        std::fs::read_to_string(&h.paths.config_path).unwrap(),
        disk_after_first
    );
}

#[tokio::test]
async fn put_providers_enforces_every_rule_in_c_with_full_sentence_and_writes_nothing() {
    let h = harness_with("", |_, _| {}, |_| {});
    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;

    let assert_refused = |status: StatusCode, body: Value, needle: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400: {body}");
        let text = body.as_str().unwrap_or_default();
        assert!(
            text.contains(needle) && text.ends_with('.'),
            "expected full sentence containing {needle:?}, got: {text:?}"
        );
    };

    // Empty name.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "", "settings": { "command": "true" } }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "empty");

    // Invalid characters in name.
    for invalid in ["bad name", "a.b", "a/b", "café"] {
        let mut bad = save_payload_from_get(&initial);
        bad["providers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "name": invalid, "settings": { "command": "true" } }));
        let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
        assert_refused(s, b, "ASCII letters");
    }

    // Duplicate name.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "dup", "settings": { "command": "true" } }));
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "dup", "settings": { "command": "true" } }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "more than once");

    // Empty command.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "nocmd", "settings": { "command": "   " } }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "no command");

    // Unknown web_dragdrop_paste.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "badpaste",
            "settings": { "command": "true", "web_dragdrop_paste": "bogus" }
        }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "file-drop paste format");

    // Removing a built-in provider.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "grok");
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "cannot be removed");

    // Renaming a built-in provider.
    let mut bad = save_payload_from_get(&initial);
    for entry in bad["providers"].as_array_mut().unwrap() {
        if entry["name"] == "claude" {
            entry["name"] = serde_json::json!("myclaude");
            entry["renamed_from"] = serde_json::json!("claude");
        }
    }
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "cannot be renamed");

    // Default provider naming a provider that does not exist.
    let mut bad = save_payload_from_get(&initial);
    bad["default_provider"] = serde_json::json!("ghost");
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_refused(s, b, "ghost");

    // Case-sensitive distinct names are allowed.
    let mut good = save_payload_from_get(&initial);
    good["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "MyTool", "settings": { "command": "true" } }));
    good["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "name": "mytool", "settings": { "command": "true" } }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &good).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn put_providers_keeps_running_tab_alive_while_new_launches_use_updated_settings() {
    let initial_toml = r#"
[providers.mytool]
command = "sh"
args = ["-c", "exec cat", "before-edit"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: Some("mytool".to_string()),
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("mytool"),
                    title: Some("live".to_string()),
                    started_providers: Vec::new(),
                    desired_running: false,
                    auto_reopen_enabled: false,
                    status: SessionStatus::Active,
                    created_at: now,
                    updated_at: now,
                    last_focused_tab: None,
                    workspace: AgentWorkspace::Managed(ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat/live".to_string(),
                        initial_branch: "feat/live".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
        },
        |engine| {
            let worktree = engine.sessions[0].directory().to_string();
            let pty = dux_core::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                std::path::Path::new(&worktree),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn live pty");
            let slot_id = engine.sessions[0].slot_tab_id().to_owned();
            engine.providers.insert(slot_id, pty);
        },
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    for entry in payload["providers"].as_array_mut().unwrap() {
        if entry["name"] == "mytool" {
            entry["settings"]["args"] = serde_json::json!(["-c", "exec cat", "after-edit"]);
        }
    }
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");

    // The already-running tab stays live, while the running provider settings updated.
    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    let mytool = after["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "mytool")
        .unwrap();
    assert_eq!(
        mytool["settings"]["args"],
        serde_json::json!(["-c", "exec cat", "after-edit"])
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
        .unwrap()
        .retain(|p| p["name"] != "unused");

    let (status, reply) = put_json(&h.app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("unused") && msg.ends_with('.'),
        "reply should name the removed provider: {reply}"
    );

    let (_, after) = get_json(&h.app, "/api/v1/providers").await;
    assert!(
        after["providers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["name"] != "unused")
    );
    let disk = std::fs::read_to_string(&h.paths.config_path).unwrap();
    assert!(!disk.contains("[providers.unused]"), "{disk}");
    assert!(disk.contains("# keep header"), "{disk}");
    assert!(disk.contains("# kept inline"), "{disk}");
    assert!(disk.contains("[providers.kept]"), "{disk}");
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
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let paths = DuxPaths {
        root: root.clone(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    std::fs::write(
        &paths.config_path,
        initial_toml.replace("__REPO__", &repo.to_string_lossy()),
    )
    .unwrap();
    {
        let store = SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("api".to_string()),
                default_provider: Some("mytool".to_string()),
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::new(),
            })
            .unwrap();
        let now = chrono::Utc::now();
        for (id, title, branch) in [("s1", "alpha", "feat/alpha"), ("s2", "beta", "feat/beta")] {
            store
                .create_session(&AgentSession {
                    id: id.to_string(),
                    slot_tab_id: format!("{id}-slot"),
                    provider: ProviderKind::new("mytool"),
                    title: Some(title.to_string()),
                    started_providers: vec!["mytool".to_string()],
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
                        branch_name: branch.to_string(),
                        initial_branch: branch.to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
        }
        store
            .insert_agent_tab(&AgentTab {
                id: "tab-1".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("mytool"),
                sort_order: 1,
                created_at: now,
            })
            .unwrap();
    }
    let mut engine = bootstrap_engine(&paths).unwrap();
    dux_core::test_provider::defuse_config(&mut engine.config);
    // Start a live PTY on beta (`s2`) before deleting `mytool`.
    let pty = dux_core::pty::PtyClient::spawn_with_env("cat", &[], &repo, 24, 80, 100, &[])
        .expect("spawn beta pty");
    engine
        .providers
        .insert(dux_core::ids::TabId::new("s2-slot"), pty);
    let (handle, _join) = spawn_engine_thread(engine);
    let app = router(handle);

    let (_, initial) = get_json(&app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    payload["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "mytool");

    let (status, reply) = put_json(&app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let msg = reply["message"].as_str().unwrap_or_default();
    for expected in ["mytool", "codex", "api", "alpha", "beta", "tab", "Running"] {
        assert!(
            msg.contains(expected),
            "reply should mention {expected:?}: {msg:?}"
        );
    }

    // Verify GET /api/v1/providers shows `mytool` gone and everything on `codex`.
    let (_, after) = get_json(&app, "/api/v1/providers").await;
    let list = after["providers"].as_array().unwrap();
    assert!(list.iter().all(|p| p["name"] != "mytool"));
    let codex = list.iter().find(|p| p["name"] == "codex").unwrap();
    assert_eq!(
        codex["usage"]["projects"],
        serde_json::json!([{ "id": "p1", "name": "api" }])
    );
    let codex_agents = codex["usage"]["agents"].as_array().unwrap();
    assert_eq!(codex_agents.len(), 2, "{codex}");
    let beta_use = codex_agents.iter().find(|a| a["id"] == "s2").unwrap();
    assert_eq!(beta_use["running"], true, "beta keeps running");
    assert_eq!(
        codex["usage"]["tabs"],
        serde_json::json!([{ "id": "tab-1", "session_id": "s1", "agent_name": "alpha", "running": false }])
    );

    // Verify spine shows beta configured for `codex` while its live tab stays
    // pinned to `mytool` until restarted.
    let (_, workspace) = get_json(&app, "/api/v1/workspace").await;
    let sessions = workspace["sessions"].as_array().unwrap();
    let beta_row = sessions.iter().find(|s| s["id"] == "s2").unwrap();
    assert_eq!(beta_row["provider"], "codex");
    assert_eq!(beta_row["tabs"][0]["has_live_process"], true);
    assert_eq!(
        beta_row["tabs"][0]["provider"], "mytool",
        "running tab keeps showing its running provider until restart: {beta_row}"
    );
    let alpha_row = sessions.iter().find(|s| s["id"] == "s1").unwrap();
    assert_eq!(alpha_row["provider"], "codex");
    assert_eq!(alpha_row["tabs"][0]["provider"], "codex");

    // Verify SQLite persisted all moves and did NOT fabricate codex in started_providers.
    let store = SessionStore::open(&paths.sessions_db_path).unwrap();
    let projects = store.load_projects().unwrap();
    assert_eq!(projects[0].default_provider.as_deref(), Some("codex"));
    let db_sessions = store.load_sessions().unwrap();
    for s in &db_sessions {
        assert_eq!(s.provider.as_str(), "codex", "session {}", s.id);
        assert!(
            !s.started_providers.iter().any(|p| p == "codex"),
            "deleting a provider must not claim codex was already started: {:?}",
            s.started_providers
        );
    }
    let db_tabs = store.load_agent_tabs().unwrap();
    for t in &db_tabs {
        assert_eq!(t.provider.as_str(), "codex", "tab {}", t.id);
    }

    // Verify config.toml updated both [providers] and [[projects]] default_provider.
    let reloaded = dux_core::config::load_config(&paths).unwrap();
    assert!(!reloaded.providers.commands.contains_key("mytool"));
    assert_eq!(
        reloaded.projects[0].default_provider.as_deref(),
        Some("codex")
    );
}

#[tokio::test]
async fn put_providers_deleting_default_provider_requires_new_default_and_moves_everything_there() {
    let initial_toml = r#"
[defaults]
provider = "mytool"

[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: Some("mytool".to_string()),
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("mytool"),
                    title: Some("alpha".to_string()),
                    started_providers: Vec::new(),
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
                        branch_name: "feat/a".to_string(),
                        initial_branch: "feat/a".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;
    // Omitting `default_provider` while deleting the current default must be refused.
    let mut no_default = save_payload_from_get(&initial);
    no_default
        .as_object_mut()
        .unwrap()
        .remove("default_provider");
    no_default["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "mytool");
    let (status, err) = put_json(&h.app, "/api/v1/providers", &no_default).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    let err_text = err.as_str().unwrap_or_default();
    assert!(
        err_text.contains("mytool") && err_text.contains("default"),
        "{err_text}"
    );

    // Naming `codex` as the new default succeeds and moves everything there.
    let mut with_default = no_default;
    with_default["default_provider"] = serde_json::json!("codex");
    let (status, reply) = put_json(&h.app, "/api/v1/providers", &with_default).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["default_provider"], "codex");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("mytool") && msg.contains("codex") && msg.contains("default"),
        "{msg}"
    );

    let store = SessionStore::open(&h.paths.sessions_db_path).unwrap();
    assert_eq!(
        store.load_projects().unwrap()[0]
            .default_provider
            .as_deref(),
        Some("codex")
    );
    assert_eq!(store.load_sessions().unwrap()[0].provider.as_str(), "codex");
}

#[tokio::test]
async fn put_providers_delete_respects_row_driver_guard() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
    const SAFARI: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) \
                          AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

    let initial_toml = r#"
[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]

[providers.unused]
command = "true"
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("mytool"),
                    title: Some("driven-agent".to_string()),
                    started_providers: Vec::new(),
                    desired_running: false,
                    auto_reopen_enabled: false,
                    status: SessionStatus::Active,
                    created_at: now,
                    updated_at: now,
                    last_focused_tab: None,
                    workspace: AgentWorkspace::Managed(ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat/driven".to_string(),
                        initial_branch: "feat/driven".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
        },
        |engine| {
            let worktree = engine.sessions[0].directory().to_string();
            let pty = dux_core::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                std::path::Path::new(&worktree),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn cat pty");
            engine
                .providers
                .insert(dux_core::ids::TabId::new("s1-slot"), pty);
        },
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = h.app.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // Firefox opens the terminal WS on `s1` and takes over so Firefox drives `s1`.
    let firefox_page = "00000000000000000000000000000001";
    let safari_page = "00000000000000000000000000000002";
    let mut ws_req = format!("ws://{addr}/ws/sessions/s1/pty?page={firefox_page}")
        .into_client_request()
        .unwrap();
    ws_req
        .headers_mut()
        .insert("user-agent", FIREFOX.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), ws.next()).await
            && let Ok(frame) = serde_json::from_str::<Value>(&text)
            && frame["event"] == "connected"
        {
            break;
        }
    }
    futures_util::SinkExt::send(
        &mut ws,
        Message::Text(r#"{"rows":30,"cols":100,"takeover":true}"#.into()),
    )
    .await
    .unwrap();
    // Wait briefly for the takeover message to register on the engine thread.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let client = reqwest::Client::new();
    let initial: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Another device (Safari) trying to delete `mytool` is refused with 423 Locked.
    let mut delete_mytool = save_payload_from_get(&initial);
    delete_mytool["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "mytool");
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&delete_mytool)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);
    let locked_body = resp.text().await.unwrap();
    assert!(
        locked_body.contains("driven-agent") && locked_body.contains("Firefox"),
        "{locked_body}"
    );

    // Safari deleting an UNUSED provider is NOT blocked.
    let mut delete_unused = save_payload_from_get(&initial);
    delete_unused["providers"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["name"] != "unused");
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&delete_unused)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    // Safari deleting `mytool` with `force_connected=true` goes ahead over the driver.
    let after_unused: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut force_delete = save_payload_from_get(&after_unused);
    force_delete["providers"]
        .as_array_mut()
        .unwrap()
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
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    drop(ws);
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
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let paths = DuxPaths {
        root: root.clone(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    std::fs::write(
        &paths.config_path,
        initial_toml.replace("__REPO__", &repo.to_string_lossy()),
    )
    .unwrap();
    {
        let store = SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("api".to_string()),
                default_provider: Some("mytool".to_string()),
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::new(),
            })
            .unwrap();
        let now = chrono::Utc::now();
        store
            .create_session(&AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: ProviderKind::new("mytool"),
                title: Some("alpha".to_string()),
                started_providers: vec!["claude".to_string(), "mytool".to_string()],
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
                    branch_name: "feat/alpha".to_string(),
                    initial_branch: "feat/alpha".to_string(),
                    branch_provenance: BranchProvenance::CreatedByDux,
                    worktree_path: repo.to_string_lossy().into_owned(),
                }),
            })
            .unwrap();
        store
            .create_session(&AgentSession {
                id: "s2".to_string(),
                slot_tab_id: "s2-slot".to_string(),
                provider: ProviderKind::new("claude"),
                title: Some("beta".to_string()),
                started_providers: vec!["mytool".to_string()],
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
                    branch_name: "feat/beta".to_string(),
                    initial_branch: "feat/beta".to_string(),
                    branch_provenance: BranchProvenance::CreatedByDux,
                    worktree_path: repo.to_string_lossy().into_owned(),
                }),
            })
            .unwrap();
        store
            .insert_agent_tab(&AgentTab {
                id: "tab-1".to_string(),
                session_id: "s2".to_string(),
                provider: ProviderKind::new("mytool"),
                sort_order: 1,
                created_at: now,
            })
            .unwrap();
    }
    let mut engine = bootstrap_engine(&paths).unwrap();
    dux_core::test_provider::defuse_config(&mut engine.config);
    // Keep `mytool`'s resume_args after defuse.
    engine
        .config
        .providers
        .commands
        .get_mut("mytool")
        .unwrap()
        .resume_args = Some(vec!["--continue".to_string()]);
    let (handle, _join) = spawn_engine_thread(engine);
    let app = router(handle);

    let (_, initial) = get_json(&app, "/api/v1/providers").await;
    let mut payload = save_payload_from_get(&initial);
    // Omit `default_provider` so it follows the rename automatically.
    payload.as_object_mut().unwrap().remove("default_provider");
    for entry in payload["providers"].as_array_mut().unwrap() {
        if entry["name"] == "mytool" {
            entry["name"] = serde_json::json!("mytool_v2");
            entry["renamed_from"] = serde_json::json!("mytool");
        }
    }

    let (status, reply) = put_json(&app, "/api/v1/providers", &payload).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["default_provider"], "mytool_v2");
    let msg = reply["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains("mytool") && msg.contains("mytool_v2") && msg.ends_with('.'),
        "reply should describe rename: {msg}"
    );

    let (_, after) = get_json(&app, "/api/v1/providers").await;
    assert_eq!(after["default_provider"], "mytool_v2");
    let list = after["providers"].as_array().unwrap();
    assert!(list.iter().all(|p| p["name"] != "mytool"));
    let v2 = list.iter().find(|p| p["name"] == "mytool_v2").unwrap();
    assert_eq!(v2["usage"]["is_default"], true);
    assert_eq!(
        v2["usage"]["projects"],
        serde_json::json!([{ "id": "p1", "name": "api" }])
    );
    assert_eq!(
        v2["usage"]["agents"],
        serde_json::json!([{ "id": "s1", "name": "alpha", "running": false }])
    );
    assert_eq!(
        v2["usage"]["tabs"],
        serde_json::json!([{ "id": "tab-1", "session_id": "s2", "agent_name": "beta", "running": false }])
    );

    // Verify SQLite updated projects, sessions, tabs, AND started_providers.
    let store = SessionStore::open(&paths.sessions_db_path).unwrap();
    assert_eq!(
        store.load_projects().unwrap()[0]
            .default_provider
            .as_deref(),
        Some("mytool_v2")
    );
    let db_sessions = store.load_sessions().unwrap();
    let s1 = db_sessions.iter().find(|s| s.id == "s1").unwrap();
    assert_eq!(s1.provider.as_str(), "mytool_v2");
    assert_eq!(s1.started_providers, vec!["claude", "mytool_v2"]);
    let s2 = db_sessions.iter().find(|s| s.id == "s2").unwrap();
    assert_eq!(s2.provider.as_str(), "claude");
    assert_eq!(s2.started_providers, vec!["mytool_v2"]);
    let db_tabs = store.load_agent_tabs().unwrap();
    let tab1 = db_tabs.iter().find(|t| t.id == "tab-1").unwrap();
    assert_eq!(tab1.provider.as_str(), "mytool_v2");
    let s1_slot = db_tabs.iter().find(|t| t.id == "s1-slot").unwrap();
    assert_eq!(s1_slot.provider.as_str(), "mytool_v2");

    // Verify config.toml updated defaults, [providers], and [[projects]].
    let reloaded = dux_core::config::load_config(&paths).unwrap();
    assert_eq!(reloaded.defaults.provider, "mytool_v2");
    assert!(!reloaded.providers.commands.contains_key("mytool"));
    assert!(reloaded.providers.commands.contains_key("mytool_v2"));
    assert_eq!(
        reloaded.projects[0].default_provider.as_deref(),
        Some("mytool_v2")
    );

    // Reopening `s1` succeeds under the renamed provider `mytool_v2`.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions/s1/reconnect")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, workspace) = get_json(&app, "/api/v1/workspace").await;
    let s1_view = workspace["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "s1")
        .unwrap();
    assert_eq!(s1_view["provider"], "mytool_v2");
    assert_eq!(s1_view["workspace"]["conversation_resumes"], true);
}

#[tokio::test]
async fn put_providers_supports_simultaneous_swap_and_rename_plus_reuse_and_refuses_bad_renames() {
    let initial_toml = r#"
[providers.alpha]
command = "sh"
args = ["-c", "exec cat", "alpha"]

[providers.beta]
command = "sh"
args = ["-c", "exec cat", "beta"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            for (id, prov, branch) in [("s1", "alpha", "feat/a"), ("s2", "beta", "feat/b")] {
                store
                    .create_session(&AgentSession {
                        id: id.to_string(),
                        slot_tab_id: format!("{id}-slot"),
                        provider: ProviderKind::new(prov),
                        title: Some(id.to_string()),
                        started_providers: vec![prov.to_string()],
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
                            branch_name: branch.to_string(),
                            initial_branch: branch.to_string(),
                            branch_provenance: BranchProvenance::CreatedByDux,
                            worktree_path: repo.to_string_lossy().into_owned(),
                        }),
                    })
                    .unwrap();
            }
        },
        |_| {},
    );

    let (_, initial) = get_json(&h.app, "/api/v1/providers").await;

    // Unknown renamed_from refused.
    let mut bad = save_payload_from_get(&initial);
    bad["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "gamma",
            "renamed_from": "ghost",
            "settings": { "command": "true" }
        }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &bad).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(b.as_str().unwrap_or_default().contains("ghost"));

    // Duplicate renamed_from refused.
    let mut dup = save_payload_from_get(&initial);
    for entry in dup["providers"].as_array_mut().unwrap() {
        if entry["name"] == "alpha" {
            entry["name"] = serde_json::json!("alpha1");
            entry["renamed_from"] = serde_json::json!("alpha");
        }
    }
    dup["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "alpha2",
            "renamed_from": "alpha",
            "settings": { "command": "true" }
        }));
    let (s, b) = put_json(&h.app, "/api/v1/providers", &dup).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert!(b.as_str().unwrap_or_default().contains("more than once"));

    // Simultaneous swap: alpha -> beta and beta -> alpha.
    let mut swap = save_payload_from_get(&initial);
    for entry in swap["providers"].as_array_mut().unwrap() {
        if entry["name"] == "alpha" {
            entry["name"] = serde_json::json!("beta");
            entry["renamed_from"] = serde_json::json!("alpha");
        } else if entry["name"] == "beta" {
            entry["name"] = serde_json::json!("alpha");
            entry["renamed_from"] = serde_json::json!("beta");
        }
    }
    let (s, reply) = put_json(&h.app, "/api/v1/providers", &swap).await;
    assert_eq!(s, StatusCode::OK, "{reply}");

    let store = SessionStore::open(&h.paths.sessions_db_path).unwrap();
    let sessions = store.load_sessions().unwrap();
    let s1 = sessions.iter().find(|s| s.id == "s1").unwrap();
    let s2 = sessions.iter().find(|s| s.id == "s2").unwrap();
    assert_eq!(s1.provider.as_str(), "beta");
    assert_eq!(s1.started_providers, vec!["beta"]);
    assert_eq!(s2.provider.as_str(), "alpha");
    assert_eq!(s2.started_providers, vec!["alpha"]);

    // Rename `alpha` -> `alpha_old` and add brand-new `alpha` in one save.
    let (_, after_swap) = get_json(&h.app, "/api/v1/providers").await;
    let mut reuse = save_payload_from_get(&after_swap);
    for entry in reuse["providers"].as_array_mut().unwrap() {
        if entry["name"] == "alpha" {
            entry["name"] = serde_json::json!("alpha_old");
            entry["renamed_from"] = serde_json::json!("alpha");
        }
    }
    reuse["providers"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "name": "alpha",
            "settings": { "command": "true" }
        }));
    let (s, reply) = put_json(&h.app, "/api/v1/providers", &reuse).await;
    assert_eq!(s, StatusCode::OK, "{reply}");

    let (_, after_reuse) = get_json(&h.app, "/api/v1/providers").await;
    let list = after_reuse["providers"].as_array().unwrap();
    let old_entry = list.iter().find(|p| p["name"] == "alpha_old").unwrap();
    let new_entry = list.iter().find(|p| p["name"] == "alpha").unwrap();
    assert_eq!(
        old_entry["usage"]["agents"],
        serde_json::json!([{ "id": "s2", "name": "s2", "running": false }])
    );
    assert_eq!(new_entry["usage"]["agents"], serde_json::json!([]));
}

#[tokio::test]
async fn put_providers_rename_respects_row_driver_guard_including_started_providers() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
    const SAFARI: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) \
                          AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

    let initial_toml = r#"
[providers.mytool]
command = "sh"
args = ["-c", "exec cat"]
"#;
    let h = harness_with(
        initial_toml,
        |store, repo| {
            store
                .upsert_project(&ProjectConfig {
                    id: "p1".to_string(),
                    path: repo.to_string_lossy().into_owned(),
                    name: Some("api".to_string()),
                    default_provider: None,
                    leading_branch: None,
                    auto_reopen_agents: None,
                    startup_command: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
            let now = chrono::Utc::now();
            // `s1` currently runs `claude`, and ONLY references `mytool` in
            // `started_providers`.
            store
                .create_session(&AgentSession {
                    id: "s1".to_string(),
                    slot_tab_id: "s1-slot".to_string(),
                    provider: ProviderKind::new("claude"),
                    title: Some("driven-resume".to_string()),
                    started_providers: vec!["mytool".to_string()],
                    desired_running: false,
                    auto_reopen_enabled: false,
                    status: SessionStatus::Active,
                    created_at: now,
                    updated_at: now,
                    last_focused_tab: None,
                    workspace: AgentWorkspace::Managed(ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "feat/driven-resume".to_string(),
                        initial_branch: "feat/driven-resume".to_string(),
                        branch_provenance: BranchProvenance::CreatedByDux,
                        worktree_path: repo.to_string_lossy().into_owned(),
                    }),
                })
                .unwrap();
        },
        |engine| {
            let worktree = engine.sessions[0].directory().to_string();
            let pty = dux_core::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                std::path::Path::new(&worktree),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn cat pty");
            engine
                .providers
                .insert(dux_core::ids::TabId::new("s1-slot"), pty);
        },
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = h.app.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let firefox_page = "00000000000000000000000000000011";
    let safari_page = "00000000000000000000000000000012";
    let mut ws_req = format!("ws://{addr}/ws/sessions/s1/pty?page={firefox_page}")
        .into_client_request()
        .unwrap();
    ws_req
        .headers_mut()
        .insert("user-agent", FIREFOX.parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), ws.next()).await
            && let Ok(frame) = serde_json::from_str::<Value>(&text)
            && frame["event"] == "connected"
        {
            break;
        }
    }
    futures_util::SinkExt::send(
        &mut ws,
        Message::Text(r#"{"rows":30,"cols":100,"takeover":true}"#.into()),
    )
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let client = reqwest::Client::new();
    let initial: Value = client
        .get(format!("http://{addr}/api/v1/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let mut rename = save_payload_from_get(&initial);
    for entry in rename["providers"].as_array_mut().unwrap() {
        if entry["name"] == "mytool" {
            entry["name"] = serde_json::json!("mytool_v2");
            entry["renamed_from"] = serde_json::json!("mytool");
        }
    }

    // Safari (not driving) is refused with 423 Locked naming agent and driver.
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", SAFARI)
        .header("x-dux-page", safari_page)
        .json(&rename)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::LOCKED);
    let locked = resp.text().await.unwrap();
    assert!(
        locked.contains("driven-resume") && locked.contains("Firefox"),
        "{locked}"
    );

    // Firefox (the driving device itself) succeeds!
    let resp = client
        .put(format!("http://{addr}/api/v1/providers"))
        .header("user-agent", FIREFOX)
        .header("x-dux-page", firefox_page)
        .json(&rename)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    drop(ws);
}
