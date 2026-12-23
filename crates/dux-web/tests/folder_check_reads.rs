//! Every read a route runs with git in an agent's folder is preceded by git
//! confirming the folder is what dux believes. Here the agent's worktree has
//! been replaced by a plain folder inside the project's checkout, which git,
//! asked there, would answer for: each read refuses in the folder's own words
//! instead of answering with the checkout's data.

use std::net::SocketAddr;
use std::path::Path;

use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::server::{RouterParams, build_app};

#[path = "support/engine_tick.rs"]
mod engine_tick;
use engine_tick::spawn_test_engine;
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

/// A server whose agent `s1`'s worktree is a plain folder inside the project's
/// checkout, which has a changed file and an untracked one of its own.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create the test directory");
    run_git(&repo, &["init", "-q", "-b", "main", "."]);
    run_git(&repo, &["config", "user.email", "t@example.com"]);
    run_git(&repo, &["config", "user.name", "t"]);
    std::fs::create_dir_all(repo.join("inside/feat")).expect("create the test directory");
    std::fs::write(repo.join("inside/feat/notes.txt"), "seed\n").expect("write the test file");
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-qm", "init"]);
    std::fs::write(repo.join("inside/feat/notes.txt"), "changed\n").expect("write the test file");
    std::fs::write(repo.join("inside/feat/new.txt"), "new\n").expect("write the test file");
    let folder = repo.join("inside/feat");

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
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: None,
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: None,
                        source_branch: "main".to_string(),
                        branch_name: "main".to_string(),
                        initial_branch: "main".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: folder.to_string_lossy().into_owned(),
                    },
                ),
            })
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    let handle = spawn_test_engine(engine, &tmp);
    let app = build_app(handle, axum::Router::new(), RouterParams::plain_http());
    (serve_on_loopback(app).await, tmp)
}

async fn get(addr: SocketAddr, path: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::get(format!("http://{addr}{path}"))
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(serde_json::Value::Null))
}

async fn post(addr: SocketAddr, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
    let resp = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .json(&body)
        .send()
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(serde_json::Value::Null))
}

/// The sentence the folder check gives for a working copy that is no longer
/// a worktree, as it appears in any answer.
const NOT_A_WORKTREE: &str = "is no longer a git worktree";

#[tokio::test]
async fn reads_in_a_folder_that_is_not_the_agents_worktree_refuse_in_its_own_words() {
    let (addr, _tmp) = boot().await;

    let (status, body) = post(
        addr,
        "/api/v1/sessions/s1/files/diff",
        serde_json::json!({ "path": "notes.txt" }),
    )
    .await;
    assert_eq!(status, 422, "the diff: {body}");
    assert!(
        body.to_string().contains(NOT_A_WORKTREE),
        "the diff: {body}"
    );

    let (status, body) = get(
        addr,
        "/api/v1/sessions/s1/changes/children?dir=sub&side=unstaged",
    )
    .await;
    assert_eq!(status, 422, "the folder listing: {body}");
    assert!(
        body.to_string().contains(NOT_A_WORKTREE),
        "the folder listing: {body}"
    );

    let (status, body) = post(
        addr,
        "/api/v1/sessions/s1/git/discard",
        serde_json::json!({ "path": "notes.txt" }),
    )
    .await;
    assert_eq!(status, 422, "the discard: {body}");
    assert!(
        body.to_string().contains(NOT_A_WORKTREE),
        "the discard: {body}"
    );

    let (status, body) = post(
        addr,
        "/api/v1/sessions/s1/git/stage-files",
        serde_json::json!({ "paths": ["notes.txt"] }),
    )
    .await;
    assert_eq!(status, 422, "the stage batch: {body}");
    assert!(
        body.to_string().contains(NOT_A_WORKTREE),
        "the stage batch: {body}"
    );

    let (status, body) = get(addr, "/api/v1/sessions/s1/uncommitted-files").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["uncommitted_files"].is_null(),
        "no count of the checkout's files: {body}"
    );
    assert!(
        body["uncommitted_files_error"]
            .to_string()
            .contains(NOT_A_WORKTREE),
        "{body}"
    );

    let (status, body) = get(addr, "/api/v1/sessions/s1/branch-unpushed").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["uncommitted_files"].is_null(),
        "no count of the checkout's files: {body}"
    );
    assert!(
        body["uncommitted_files_error"]
            .to_string()
            .contains(NOT_A_WORKTREE),
        "{body}"
    );

    let (status, body) = get(addr, "/api/v1/sessions/s1/branch-pushed").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["pushed"].is_null(), "{body}");
    assert!(
        body["refused"].to_string().contains(NOT_A_WORKTREE),
        "{body}"
    );
}
