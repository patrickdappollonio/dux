//! An agent whose worktree the person replaced with one of their own at the same path, which
//! an earlier look found and recorded, through the routes the browser uses: the editor, a
//! dropped file and the Changes pane each leave the person's folder as it is and say that dux
//! cannot confirm the folder is the one it made.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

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

/// What every refusal says.
const CANNOT_CONFIRM: &str = "cannot confirm the folder at";

fn git(cwd: &Path, args: &[&str]) {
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

fn agent(worktree: &Path) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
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
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "feat".to_string(),
            initial_branch: "feat".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string_lossy().into_owned(),
        }),
    }
}

/// A server with agent `s1`, whose worktree dux made and recorded; the person then removed
/// it and added their own on branch `mine` at its path, with a file of theirs in it, and a
/// look recorded that before this dux started.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir, PathBuf) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().canonicalize().expect("the scratch folder");
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create the repository folder");
    git(&repo, &["init", "-q", "-b", "main", "."]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("seed.txt"), "seed\n").expect("write the seed file");
    git(&repo, &["add", "seed.txt"]);
    git(&repo, &["commit", "-qm", "init"]);

    let paths = paths_in(&root);
    let worktree = root.join("worktrees").join("repo").join("feat");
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
            .expect("save the project");
        drop(store);
        dux_core::test_git::add_dux_worktree(
            &repo,
            "feat",
            &worktree,
            &paths.sessions_db_path,
            "p1",
        );
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .create_session(&agent(&worktree))
            .expect("save the agent");
        let record = store
            .agent_worktree_now("s1")
            .expect("read the agent's worktree record")
            .expect("the agent's worktree record");
        git(
            &repo,
            &["worktree", "remove", "--force", worktree.to_str().unwrap()],
        );
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "mine",
                worktree.to_str().unwrap(),
            ],
        );
        std::fs::write(worktree.join("theirs.txt"), "the person's\n").expect("their file");
        store
            .note_worktree_replaced(record.id, record.identity)
            .expect("record what the look found");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    let handle = spawn_test_engine(engine, &tmp);
    let app = build_app(handle, axum::Router::new(), RouterParams::plain_http());
    let addr = serve_on_loopback(app).await;
    (addr, tmp, worktree)
}

/// Every file in `folder` and what it holds, sorted.
fn contents(folder: &Path) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = std::fs::read_dir(folder)
        .expect("read the folder")
        .map(|entry| {
            let entry = entry.expect("an entry");
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            (entry.file_name().to_string_lossy().into_owned(), text)
        })
        .collect();
    files.sort();
    files
}

/// Posts `body` to the agent's editor route `route`, and checks it is refused with the
/// sentence and leaves the folder as it was.
async fn editor_refuses(route: &str, body: serde_json::Value) {
    let (addr, _tmp, worktree) = boot().await;
    let before = contents(&worktree);

    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/v1/sessions/s1/files/{route}"))
        .json(&body)
        .send()
        .await
        .expect("send the request");

    let status = resp.status();
    let text = resp.text().await.expect("the answer");
    assert_eq!(status, 422, "{text}");
    assert!(text.contains(CANNOT_CONFIRM), "{text}");
    assert_eq!(contents(&worktree), before);
}

#[tokio::test]
async fn the_editor_reads_nothing_in_a_replaced_worktree() {
    editor_refuses("read", serde_json::json!({ "path": "theirs.txt" })).await;
}

#[tokio::test]
async fn the_editor_saves_nothing_in_a_replaced_worktree() {
    editor_refuses(
        "write",
        serde_json::json!({ "path": "theirs.txt", "content": "dux's\n" }),
    )
    .await;
}

#[tokio::test]
async fn the_editor_creates_no_file_in_a_replaced_worktree() {
    editor_refuses("create-file", serde_json::json!({ "path": "new.txt" })).await;
}

#[tokio::test]
async fn the_editor_creates_no_folder_in_a_replaced_worktree() {
    editor_refuses("create-dir", serde_json::json!({ "path": "new" })).await;
}

#[tokio::test]
async fn the_editor_renames_nothing_in_a_replaced_worktree() {
    editor_refuses(
        "rename",
        serde_json::json!({ "from": "theirs.txt", "to": "moved.txt" }),
    )
    .await;
}

#[tokio::test]
async fn the_editor_deletes_nothing_in_a_replaced_worktree() {
    editor_refuses("delete", serde_json::json!({ "path": "theirs.txt" })).await;
}

/// Posts a dropped file for the agent at `query`, and checks it is refused with the sentence
/// and leaves the folder as it was.
async fn drop_refused(query: &str) {
    let (addr, _tmp, worktree) = boot().await;
    let before = contents(&worktree);

    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/v1/file-drop?{query}"))
        .body("dropped\n")
        .send()
        .await
        .expect("send the request");

    let status = resp.status();
    let text = resp.text().await.expect("the answer");
    assert_eq!(status, 422, "{text}");
    assert!(text.contains(CANNOT_CONFIRM), "{text}");
    assert_eq!(contents(&worktree), before);
}

#[tokio::test]
async fn a_file_dropped_on_the_agent_is_not_saved_in_a_replaced_worktree() {
    drop_refused("pty=s1&filename=dropped.txt").await;
}

#[tokio::test]
async fn a_file_dropped_on_the_editors_tree_is_not_saved_in_a_replaced_worktree() {
    drop_refused("pty=s1&filename=dropped.txt&dir=").await;
}

/// The Changes pane lists nothing from the person's folder and says why, as for a working copy
/// that is gone.
#[tokio::test]
async fn the_changes_pane_of_a_replaced_worktree_lists_nothing_and_says_why() {
    let (addr, _tmp, _worktree) = boot().await;
    let client = reqwest::Client::new();

    let changes: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1/changes"))
        .send()
        .await
        .expect("send the request")
        .json()
        .await
        .expect("the changes");
    let sessions: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions"))
        .send()
        .await
        .expect("send the request")
        .json()
        .await
        .expect("the agents");

    assert_eq!(changes["staged"], serde_json::json!([]), "{changes}");
    assert_eq!(changes["unstaged"], serde_json::json!([]), "{changes}");
    let workspace = &sessions[0]["workspace"];
    assert_eq!(workspace["worktree_replaced"], true, "{workspace}");
    assert!(
        workspace["quiet_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains(CANNOT_CONFIRM)),
        "{workspace}"
    );
}
