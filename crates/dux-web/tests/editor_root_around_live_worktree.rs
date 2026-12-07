//! A terminal's editor is rooted at the folder the terminal started in, and
//! that folder can contain an agent's worktree (a project terminal starts at
//! the repository root, which holds any worktree kept inside the repository,
//! such as `.worktrees/`). Such an editor refuses to delete or move a live
//! agent's worktree, while ordinary writes and moves elsewhere in its root
//! still work.

use axum::Router;
use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::engine_actor::spawn_engine_thread_with_tick;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::{AppState, RouterParams, build_app};
use engine_tick::TEST_ENGINE_TICK;

#[path = "support/editor_session.rs"]
mod editor_session;
use editor_session::session;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

struct Fixture {
    _tmp: dux_core::test_scratch::ScratchDir,
    worktree: std::path::PathBuf,
    repo: std::path::PathBuf,
    client: reqwest::Client,
    prefix: String,
}

async fn fixture() -> Fixture {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    let worktree = repo.join(".worktrees").join("agent");
    std::fs::create_dir_all(&worktree).expect("create the test directory");
    std::fs::write(worktree.join("a.txt"), "a\n").expect("write the test file");
    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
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
            .create_session(&session("s1", worktree.to_string_lossy().as_ref()))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let _ops = engine.worktree_ops().clone();
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/projects/p1/terminals"))
        .send()
        .await
        .expect("send the request");
    assert_eq!(resp.status(), 201);
    let body: serde_json::Value = resp.json().await.expect("the response body is JSON");
    let tid = body["terminal_id"]
        .as_str()
        .expect("the response names the terminal")
        .to_string();
    let prefix = format!("http://{addr}/api/v1/projects/p1/terminals/{tid}/files");

    Fixture {
        _tmp: tmp,
        worktree,
        repo,
        client,
        prefix,
    }
}

#[tokio::test]
async fn a_terminal_editor_does_not_delete_a_live_agents_worktree() {
    let Fixture {
        _tmp,
        worktree,
        client,
        prefix,
        ..
    } = fixture().await;
    // Nothing is being removed. The user deletes the folder `.worktrees/agent`
    // from the project terminal's file tree: that folder IS agent s1's
    // worktree, and the agent record is the first occupant the one occupancy
    // question names, so the delete is refused.
    let resp = client
        .post(format!("{prefix}/delete"))
        .json(&serde_json::json!({ "path": ".worktrees/agent" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    assert!(
        worktree.exists(),
        "the project terminal's editor deleted {} (answered {status}), the worktree of agent \
         s1, which is still in the sidebar; no occupancy check stood in the way",
        worktree.display()
    );
    assert_eq!(status, reqwest::StatusCode::CONFLICT);
    assert_eq!(
        resp.headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("in-the-way"),
        "the occupancy refusal must carry x-dux-reason: in-the-way"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "in-the-way", "{body}");
    let text = body["message"].as_str().unwrap();
    assert!(
        text.contains("did not delete"),
        "the refusal names what it did not do: {text}"
    );
}

#[tokio::test]
async fn a_terminal_editor_does_not_move_a_live_agents_worktree() {
    let Fixture {
        _tmp,
        worktree,
        repo,
        client,
        prefix,
    } = fixture().await;
    // Moving the worktree away removes it from under the agent just as much
    // as deleting it.
    let resp = client
        .post(format!("{prefix}/rename"))
        .json(&serde_json::json!({ "from": ".worktrees/agent", "to": "moved" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        resp.headers()
            .get(dux_core::answer::REASON_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("in-the-way"),
        "the occupancy refusal must carry x-dux-reason: in-the-way"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "in-the-way", "{body}");
    let text = body["message"].as_str().unwrap();
    assert!(text.contains("did not move"), "{text}");
    assert!(worktree.exists() && !repo.join("moved").exists());

    std::fs::write(repo.join("loose.txt"), "x\n").unwrap();
    // An ordinary move outside any occupied folder still works.
    let resp = client
        .post(format!("{prefix}/rename"))
        .json(&serde_json::json!({ "from": "loose.txt", "to": "free.txt" }))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    assert!(
        status.is_success(),
        "{status}: {}",
        resp.text().await.unwrap()
    );
    assert!(repo.join("free.txt").exists());
}
