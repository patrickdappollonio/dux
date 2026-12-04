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
