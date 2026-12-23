//! User journeys for the add-project dialog's "Check out the default branch
//! before adding" box, against a real router, a real engine, real SQLite and a
//! real git repository whose `origin` is a local bare repository.
//!
//! The repository's remote default (`origin/HEAD`) is `main`, but the working
//! copy sits on `feature`, which carries a commit `main` does not have. That
//! commit is how each journey tells which branch a new agent's worktree was
//! started from: the dialog promises "New worktrees will branch from ..." and
//! these tests hold it to that sentence.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dux_core::config::ProviderCommandConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::spawn_test_engine;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = dux_core::test_git::fixture_git()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fixture {
    addr: SocketAddr,
    tmp: dux_core::test_scratch::ScratchDir,
    repo: PathBuf,
    /// The commit only `feature` has.
    feature_commit: String,
}

impl Fixture {
    fn db_path(&self) -> PathBuf {
        self.tmp.path().join("dux").join("sessions.sqlite3")
    }
}

/// A clone of a bare `origin` whose HEAD names `main`, checked out on `feature`
/// with one commit of its own, pushed so the pre-create pull has an upstream.
fn repo_on_a_feature_branch(root: &Path) -> (PathBuf, String) {
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).expect("create the test directory");
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["config", "user.email", "t@example.com"]);
    git(&seed, &["config", "user.name", "Test"]);
    std::fs::write(seed.join("README.md"), "base\n").expect("write the test file");
    git(&seed, &["add", "README.md"]);
    git(&seed, &["commit", "-q", "-m", "base"]);

    let origin = root.join("origin.git");
    git(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            seed.to_string_lossy().as_ref(),
            origin.to_string_lossy().as_ref(),
        ],
    );

    let repo = root.join("repo");
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_string_lossy().as_ref(),
            repo.to_string_lossy().as_ref(),
        ],
    );
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    // A clone records origin/HEAD, which is how dux KNOWS the default branch.
    assert_eq!(
        git(&repo, &["symbolic-ref", "refs/remotes/origin/HEAD"]),
        "refs/remotes/origin/main"
    );
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("feature.txt"), "only on feature\n").expect("write the test file");
    git(&repo, &["add", "feature.txt"]);
    git(&repo, &["commit", "-q", "-m", "feature work"]);
    git(&repo, &["push", "-q", "-u", "origin", "feature"]);
    let feature_commit = git(&repo, &["rev-parse", "HEAD"]);
    (repo, feature_commit)
}

async fn boot() -> Fixture {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let (repo, feature_commit) = repo_on_a_feature_branch(tmp.path());

    let state = tmp.path().join("dux");
    let paths = paths_in(&state);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    // The agent CLI is the one thing that cannot run here; `cat` stands in for
    // it so the create journey spawns a real PTY.
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    Fixture {
        addr,
        tmp,
        repo,
        feature_commit,
    }
}

/// Whether the add-project box that checks the default branch out is ticked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Checkout {
    /// Ticked: check the default branch out first.
    Default,
    /// Not ticked: add the repository on the branch it is on.
    AsIs,
}

/// Add the repository through the real route and return the new project's id,
/// waiting out the checkout worker when the box was ticked.
async fn add_project(f: &Fixture, checkout: Checkout) -> String {
    let resp = reqwest::Client::new()
        .post(format!("http://{}/api/v1/projects", f.addr))
        .json(&serde_json::json!({
            "path": f.repo.to_string_lossy(),
            "name": "repo",
            "checkout_default": checkout == Checkout::Default,
        }))
        .send()
        .await
        .expect("send the request");
    let status = resp.status();
    assert!(status.is_success(), "add must succeed, got {status}");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let projects: serde_json::Value =
            reqwest::get(format!("http://{}/api/v1/projects", f.addr))
                .await
                .expect("send the request")
                .json()
                .await
                .expect("the response body is JSON");
        if let Some(project) = projects.as_array().and_then(|list| list.first()) {
            return project["id"]
                .as_str()
                .expect("the project has an id")
                .to_string();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the project never appeared"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Create an agent in the project through the real route and return its
/// worktree path once the engine has one on disk.
async fn create_agent(f: &Fixture, project_id: &str) -> PathBuf {
    let resp = reqwest::Client::new()
        .post(format!("http://{}/api/v1/sessions", f.addr))
        .json(&serde_json::json!({"kind": "new", "project_id": project_id, "name": "agent-one"}))
        .send()
        .await
        .expect("send the request");
    let status = resp.status();
    assert!(
        status.is_success(),
        "create must succeed, got {status}: {}",
        resp.text().await.unwrap_or_default()
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let sessions: serde_json::Value =
            reqwest::get(format!("http://{}/api/v1/sessions", f.addr))
                .await
                .expect("send the request")
                .json()
                .await
                .expect("the response body is JSON");
        let worktree = sessions.as_array().and_then(|list| {
            list.iter().find_map(|s| {
                s["workspace"]["worktree_path"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|path| path.join(".git").exists())
            })
        });
        if let Some(worktree) = worktree {
            return worktree;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the agent's worktree never appeared: {sessions}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn contains_commit(worktree: &Path, commit: &str) -> bool {
    dux_core::test_git::fixture_git()
        .args(["merge-base", "--is-ancestor", commit, "HEAD"])
        .current_dir(worktree)
        .status()
        .expect("run git")
        .success()
}

fn stored_base(f: &Fixture, project_id: &str) -> Option<String> {
    SessionStore::open(&f.db_path())
        .expect("open the session store")
        .load_projects()
        .expect("open the session store")
        .into_iter()
        .find(|p| p.id == project_id)
        .and_then(|p| p.leading_branch)
}

#[tokio::test]
async fn adding_without_the_checkout_branches_new_worktrees_from_the_current_branch() {
    let f = boot().await;

    let project_id = add_project(&f, Checkout::AsIs).await;

    assert_eq!(
        stored_base(&f, &project_id).as_deref(),
        Some("feature"),
        "an unticked box records the branch the folder is on as the project's base"
    );
    let worktree = create_agent(&f, &project_id).await;
    assert!(
        contains_commit(&worktree, &f.feature_commit),
        "the dialog said new worktrees branch from \"feature\", so the worktree must carry its commit"
    );
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "feature",
        "the user's folder stays where it was"
    );
}

#[tokio::test]
async fn adding_with_the_checkout_branches_new_worktrees_from_the_default_branch() {
    let f = boot().await;

    let project_id = add_project(&f, Checkout::Default).await;

    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "main",
        "a ticked box checks the default branch out in the user's folder"
    );
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("main"));
    let worktree = create_agent(&f, &project_id).await;
    assert!(
        !contains_commit(&worktree, &f.feature_commit),
        "new worktrees branch from \"main\", which does not have the feature commit"
    );
}

/// `origin/HEAD` still names `main` after the remote's `main` is gone (a
/// fetch that pruned it), and the box checks out the branch it names.
#[tokio::test]
async fn adding_with_the_checkout_uses_the_default_that_origin_head_names_when_its_branch_is_gone()
{
    let f = boot().await;
    git(&f.repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "refs/remotes/origin/HEAD"]),
        "refs/remotes/origin/main"
    );

    let project_id = add_project(&f, Checkout::Default).await;

    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "main",
        "a ticked box checks out the branch origin/HEAD names"
    );
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("main"));
}

#[tokio::test]
async fn checking_out_the_default_branch_later_moves_the_project_base_to_it() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));

    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/{project_id}/checkout-default",
            f.addr
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "got {}", resp.status());

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while stored_base(&f, &project_id).as_deref() != Some("main") {
        assert!(
            std::time::Instant::now() < deadline,
            "the project's base never moved to the default branch"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(git(&f.repo, &["symbolic-ref", "--short", "HEAD"]), "main");
    let worktree = create_agent(&f, &project_id).await;
    assert!(
        !contains_commit(&worktree, &f.feature_commit),
        "after checking out the default branch, new worktrees branch from it"
    );
}

/// The confirmation a person reads in the browser names the branch and the
/// project, and it arrives over the real events socket carrying the parts it was
/// built from, so the toast draws both as chips. The plain sentence beside them
/// is the terminal UI's, byte for byte, quotes included.
#[tokio::test]
async fn the_checkout_confirmation_reaches_the_browser_with_its_names_as_parts() {
    use futures_util::StreamExt;

    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws/events", f.addr))
        .await
        .unwrap();

    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/{project_id}/checkout-default",
            f.addr
        ))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "got {}", resp.status());

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let frame = loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the checkout never reported its outcome on the events socket"
        );
        let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
        else {
            continue;
        };
        let Ok(text) = message.into_text() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if value["event"] == "status"
            && value["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("Checked out"))
        {
            break value;
        }
    };

    assert_eq!(
        frame["message"],
        "Checked out \"main\" for project \"repo\". New worktrees branch from \"main\" now."
    );
    assert_eq!(
        frame["segments"],
        serde_json::json!([
            "Checked out ",
            {"name": "main", "quoted": true},
            " for project ",
            {"name": "repo", "quoted": true},
            ". New worktrees branch from ",
            {"name": "main", "quoted": true},
            " now."
        ])
    );
}

// ── Change base branch ──────────────────────────────────────────────────────
//
// The project is added on `feature`, so its base is `feature`. Each journey then
// moves the base elsewhere through the real routes and holds the result to what
// the confirmation promises: the folder is on the branch, SQLite records it as
// the base, and a new agent's worktree starts from it.

/// Create local branch `branch` from `main` with a commit of its own touching
/// `file`, leaving the folder on `feature`. Returns that commit.
fn local_branch_off_main(repo: &Path, branch: &str, file: &str) -> String {
    git(repo, &["switch", "-q", "-c", branch, "main"]);
    std::fs::write(repo.join(file), format!("only on {branch}\n")).expect("write the test file");
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", &format!("{branch} work")]);
    let commit = git(repo, &["rev-parse", "HEAD"]);
    git(repo, &["switch", "-q", "feature"]);
    commit
}

async fn list_branches(f: &Fixture, project_id: &str) -> (reqwest::StatusCode, serde_json::Value) {
    let resp = reqwest::get(format!(
        "http://{}/api/v1/projects/{project_id}/branches",
        f.addr
    ))
    .await
    .expect("send the request");
    let status = resp.status();
    let text = resp.text().await.expect("read the response body");
    let body = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
    (status, body)
}

fn branch_entry<'a>(listing: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    listing["branches"]
        .as_array()
        .expect("a branches array")
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("{name} is not listed: {listing}"))
}

async fn change_base(f: &Fixture, project_id: &str, branch: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/{project_id}/base-branch",
            f.addr
        ))
        .json(&serde_json::json!({ "branch": branch }))
        .send()
        .await
        .expect("send the request")
}

async fn wait_for_base(f: &Fixture, project_id: &str, branch: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while stored_base(f, project_id).as_deref() != Some(branch) {
        assert!(
            std::time::Instant::now() < deadline,
            "the project's base never moved to {branch}: still {:?}",
            stored_base(f, project_id)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

type EventsSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn events_socket(f: &Fixture) -> EventsSocket {
    tokio_tungstenite::connect_async(format!("ws://{}/ws/events", f.addr))
        .await
        .expect("open the websocket")
        .0
}

/// The first status frame on the events socket whose message starts with
/// `prefix`.
async fn status_frame(ws: &mut EventsSocket, prefix: &str) -> serde_json::Value {
    use futures_util::StreamExt;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no status starting with {prefix:?} reached the events socket"
        );
        let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
        else {
            continue;
        };
        let Ok(text) = message.into_text() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if value["event"] == "status"
            && value["message"]
                .as_str()
                .is_some_and(|m| m.starts_with(prefix))
        {
            return value;
        }
    }
}

#[tokio::test]
async fn changing_the_base_to_a_local_branch_switches_the_folder_and_new_worktrees_branch_from_it()
{
    let f = boot().await;
    let develop_commit = local_branch_off_main(&f.repo, "develop", "develop.txt");
    let project_id = add_project(&f, Checkout::AsIs).await;
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));

    let (status, listing) = list_branches(&f, &project_id).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{listing}");
    assert_eq!(branch_entry(&listing, "develop")["location"], "local");
    assert_eq!(
        branch_entry(&listing, "develop")["held_by"],
        serde_json::Value::Null
    );
    assert_eq!(listing["fetched"], true, "{listing}");

    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "develop").await;
    // The checkout runs on after the answer, so the change is accepted with
    // the record that follows it.
    assert_eq!(resp.status().as_u16(), 202);
    let operation = resp
        .headers()
        .get("x-dux-operation")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let record: serde_json::Value = resp.json().await.expect("the record");
    assert_eq!(record["kind"], "project.set_base", "{record}");
    assert_eq!(record["id"].as_str(), operation.as_deref());

    let done = status_frame(&mut ws, "Checked out").await;
    assert_eq!(
        done["message"],
        "Checked out \"develop\" for project \"repo\". New worktrees branch from \"develop\" now."
    );
    wait_for_base(&f, &project_id, "develop").await;
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "develop"
    );
    let worktree = create_agent(&f, &project_id).await;
    assert!(
        contains_commit(&worktree, &develop_commit),
        "new worktrees branch from \"develop\" now"
    );
    assert!(
        !contains_commit(&worktree, &f.feature_commit),
        "and no longer from \"feature\""
    );

    // The base is SQLite's alone: a later config write for the same project
    // still leaves it out of the portable config.
    let resp = reqwest::Client::new()
        .patch(format!("http://{}/api/v1/projects/{project_id}", f.addr))
        .json(&serde_json::json!({ "auto_reopen_agents": true }))
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "got {}", resp.status());
    let config_path = f.tmp.path().join("dux").join("config.toml");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let saved = loop {
        let saved = std::fs::read_to_string(&config_path).unwrap_or_default();
        if saved.contains("auto_reopen_agents = true") {
            break saved;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the project settings never reached config.toml: {saved}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        !saved.contains("leading_branch") && !saved.contains("develop"),
        "the base must never be written to config: {saved}"
    );
}

#[tokio::test]
async fn changing_the_base_to_a_branch_only_origin_has_creates_the_local_branch_even_without_guessing()
 {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    // Someone pushes `release` after this clone was made, so only the listing's
    // fetch can bring it in; and guessing is off, so only an explicit tracking
    // branch can check it out.
    let seed = f.tmp.path().join("seed");
    git(&seed, &["switch", "-q", "-c", "release"]);
    std::fs::write(seed.join("release.txt"), "only on release\n").unwrap();
    git(&seed, &["add", "release.txt"]);
    git(&seed, &["commit", "-q", "-m", "release work"]);
    let release_commit = git(&seed, &["rev-parse", "HEAD"]);
    let origin = f.tmp.path().join("origin.git");
    git(
        &seed,
        &["push", "-q", origin.to_string_lossy().as_ref(), "release"],
    );
    git(&f.repo, &["config", "checkout.guess", "false"]);

    let (status, listing) = list_branches(&f, &project_id).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{listing}");
    assert_eq!(branch_entry(&listing, "release")["location"], "remote");

    let resp = change_base(&f, &project_id, "release").await;
    assert!(resp.status().is_success(), "got {}", resp.status());
    wait_for_base(&f, &project_id, "release").await;

    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "release"
    );
    assert_eq!(
        git(
            &f.repo,
            &["rev-parse", "--abbrev-ref", "release@{upstream}"]
        ),
        "origin/release",
        "the local branch tracks the one on origin"
    );
    let worktree = create_agent(&f, &project_id).await;
    assert!(contains_commit(&worktree, &release_commit));
}

#[tokio::test]
async fn a_folder_with_conflicting_changes_refuses_the_switch_and_keeps_the_base() {
    let f = boot().await;
    local_branch_off_main(&f.repo, "develop", "README.md");
    let project_id = add_project(&f, Checkout::AsIs).await;
    // An uncommitted edit to the very file `develop` changes: git will not
    // carry it across the switch.
    std::fs::write(f.repo.join("README.md"), "edited in the folder\n").unwrap();

    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "develop").await;
    assert!(resp.status().is_success(), "got {}", resp.status());

    let frame = status_frame(&mut ws, "Couldn't check out").await;
    assert_eq!(
        frame["message"],
        format!(
            "Couldn't check out \"develop\" in {}. Resolve in your terminal and retry.",
            // The project's real path, which macOS reaches through a symlink.
            f.repo.canonicalize().unwrap().display()
        )
    );
    assert_eq!(frame["tone"], "error");
    assert_eq!(frame["sticky"], true, "the fix is outside the toast");
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
}

/// The change followed as an operation, as the command line asks for it:
/// the record it answers with, read again once it has an outcome.
async fn followed_base_change(f: &Fixture, project_id: &str, branch: &str) -> serde_json::Value {
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/{project_id}/base-branch?operation=1",
            f.addr
        ))
        .json(&serde_json::json!({ "branch": branch }))
        .send()
        .await
        .expect("send the request");
    assert_eq!(resp.status().as_u16(), 202, "the change is followed");
    let record: serde_json::Value = resp.json().await.expect("the record is JSON");
    assert_eq!(record["kind"], "project.set_base", "{record}");
    let id = record["id"].as_str().expect("the record has an id");
    reqwest::get(format!(
        "http://{}/api/v1/operations/{id}?wait_seconds=20",
        f.addr
    ))
    .await
    .expect("read the record")
    .json()
    .await
    .expect("the record is JSON")
}

/// Followed as an operation, the change ends with the checkout's own outcome,
/// so a client learns whether the folder switched, not only that it was asked.
#[tokio::test]
async fn a_followed_base_change_ends_with_the_checkouts_own_outcome() {
    let f = boot().await;
    local_branch_off_main(&f.repo, "develop", "README.md");
    let project_id = add_project(&f, Checkout::AsIs).await;
    std::fs::write(f.repo.join("README.md"), "edited in the folder\n").unwrap();

    let refused = followed_base_change(&f, &project_id, "develop").await;
    assert_eq!(refused["state"], "failed", "{refused}");
    assert_eq!(
        refused["message"],
        format!(
            "Couldn't check out \"develop\" in {}. Resolve in your terminal and retry.",
            f.repo.canonicalize().unwrap().display()
        )
    );
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));

    git(&f.repo, &["checkout", "--", "README.md"]);
    let switched = followed_base_change(&f, &project_id, "develop").await;
    assert_eq!(switched["state"], "succeeded", "{switched}");
    assert_eq!(
        switched["message"],
        "Checked out \"develop\" for project \"repo\". New worktrees branch from \"develop\" now."
    );
    wait_for_base(&f, &project_id, "develop").await;
}

#[tokio::test]
async fn a_branch_an_agent_holds_is_listed_as_held_and_refused_if_posted() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    let worktree = create_agent(&f, &project_id).await;

    let (status, listing) = list_branches(&f, &project_id).await;
    assert_eq!(status, reqwest::StatusCode::OK, "{listing}");
    let held = branch_entry(&listing, "agent-one");
    let holder = PathBuf::from(held["held_by"].as_str().expect("a holder"));
    assert_eq!(
        holder.canonicalize().unwrap(),
        worktree.canonicalize().unwrap(),
        "{listing}"
    );
    assert_eq!(
        branch_entry(&listing, "feature")["held_by"],
        serde_json::Value::Null,
        "the branch the project folder is on is not held by anything else"
    );

    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "agent-one").await;
    assert!(resp.status().is_success(), "got {}", resp.status());
    let frame = status_frame(&mut ws, "Can't change the base branch").await;
    assert_eq!(
        frame["message"],
        "Can't change the base branch of project \"repo\" to \"agent-one\": the worktree of \
         agent \"agent-one\" has it checked out, and git checks a branch out in one place at a \
         time. Pick another branch, or delete agent \"agent-one\" together with its worktree but \
         keep its branch: in the delete dialog, tick the box that deletes the worktree and \
         untick the one that also deletes the branch."
    );
    assert_eq!(frame["tone"], "error");
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
}

#[tokio::test]
async fn the_branch_listing_survives_a_failed_fetch_and_says_so() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    // origin is gone: a local path that does not exist, so no network is tried.
    let gone = f.tmp.path().join("gone.git");
    git(
        &f.repo,
        &[
            "remote",
            "set-url",
            "origin",
            gone.to_string_lossy().as_ref(),
        ],
    );

    let (status, listing) = list_branches(&f, &project_id).await;

    assert_eq!(status, reqwest::StatusCode::OK, "{listing}");
    assert_eq!(listing["fetched"], false, "{listing}");
    assert!(
        listing["fetch_error"]
            .as_str()
            .is_some_and(|e| e.contains("git fetch origin failed")),
        "{listing}"
    );
    assert_eq!(branch_entry(&listing, "feature")["location"], "local");
    assert_eq!(branch_entry(&listing, "main")["location"], "local");
}

#[tokio::test]
async fn both_base_branch_routes_refuse_a_project_whose_folder_is_gone() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    std::fs::rename(&f.repo, f.tmp.path().join("moved-away")).unwrap();

    let (status, body) = list_branches(&f, &project_id).await;
    assert_eq!(status, reqwest::StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "refused", "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("repo") && m.contains("missing")),
        "{body}"
    );
    assert!(
        body["segments"]
            .as_array()
            .is_some_and(|segs| segs.iter().any(|s| s["name"] == "repo")),
        "{body}"
    );

    // The engine may not have noticed the folder is gone yet, so the change is
    // accepted and its worker is the one that finds out, in the same words.
    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "main").await;
    let accepted = resp.status();
    if accepted.is_success() {
        let frame = status_frame(&mut ws, "Cannot change base branch").await;
        assert_eq!(
            frame["message"],
            "Cannot change base branch: path not found for \"repo\""
        );
        assert_eq!(frame["tone"], "error");
    } else {
        assert_eq!(accepted, reqwest::StatusCode::UNPROCESSABLE_ENTITY);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(
            body["message"],
            "Cannot change base branch: path not found for \"repo\""
        );
    }
    assert_eq!(stored_base(&f, &project_id).as_deref(), Some("feature"));
}

// ── Following the refusal's own advice ──────────────────────────────────────
//
// Each way out the held-branch refusal names must free the branch AND keep it,
// because that branch is the one the user asked for as the base. These follow
// the advice exactly, then retry.

async fn sessions(f: &Fixture) -> serde_json::Value {
    reqwest::get(format!("http://{}/api/v1/sessions", f.addr))
        .await
        .expect("send the request")
        .json()
        .await
        .expect("the response body is JSON")
}

async fn delete_agent_and_wait(f: &Fixture, query: &str) {
    let id = sessions(f).await[0]["id"]
        .as_str()
        .expect("the agent has an id")
        .to_string();
    let resp = reqwest::Client::new()
        .delete(format!("http://{}/api/v1/sessions/{id}{query}", f.addr))
        .send()
        .await
        .expect("send the request");
    assert!(resp.status().is_success(), "delete got {}", resp.status());
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !sessions(f)
        .await
        .as_array()
        .is_some_and(std::vec::Vec::is_empty)
    {
        assert!(std::time::Instant::now() < deadline, "agent never left");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn local_branch_exists(repo: &Path, branch: &str) -> bool {
    dux_core::test_git::fixture_git()
        .arg("-C")
        .arg(repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("run git")
        .success()
}

/// Retry the change and expect it to land: the folder on `branch`, the base
/// saved, and the branch still there.
async fn change_base_succeeds(f: &Fixture, project_id: &str, branch: &str) {
    let mut ws = events_socket(f).await;
    let resp = change_base(f, project_id, branch).await;
    assert!(resp.status().is_success(), "got {}", resp.status());
    let done = status_frame(&mut ws, "Checked out").await;
    assert!(
        done["message"]
            .as_str()
            .is_some_and(|m| m.contains(&format!("\"{branch}\""))),
        "{done}"
    );
    wait_for_base(f, project_id, branch).await;
    assert_eq!(git(&f.repo, &["symbolic-ref", "--short", "HEAD"]), branch);
    assert!(local_branch_exists(&f.repo, branch));
}

/// The agent's advice: delete it together with its worktree, branch box
/// unticked. The retry then switches the folder to the branch, which is kept.
#[tokio::test]
async fn deleting_the_agent_with_its_worktree_but_not_its_branch_frees_and_keeps_it() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    let worktree = create_agent(&f, &project_id).await;

    delete_agent_and_wait(&f, "?delete_worktree=true&delete_branch=false").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while worktree.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the worktree was never removed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(local_branch_exists(&f.repo, "agent-one"));

    change_base_succeeds(&f, &project_id, "agent-one").await;
}

/// The dialog's default keeps the worktree, so the branch stays held; the
/// refusal then names no agent and points at the worktree manager instead.
/// Following THAT advice (remove the worktree there, branch box unticked)
/// frees the branch and keeps it.
#[tokio::test]
async fn a_worktree_no_agent_holds_points_at_the_worktree_manager_and_that_way_out_works() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    let worktree = create_agent(&f, &project_id).await;

    // The delete dialog's default: worktree box unticked.
    delete_agent_and_wait(&f, "").await;

    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "agent-one").await;
    assert!(resp.status().is_success(), "got {}", resp.status());
    let frame = status_frame(&mut ws, "Can't change the base branch").await;
    let holder = frame["segments"]
        .as_array()
        .and_then(|segments| {
            segments
                .iter()
                .filter_map(|segment| segment["name"].as_str())
                .find(|name| name.starts_with('/'))
        })
        .expect("the refusal names the worktree")
        .to_string();
    assert_eq!(
        frame["message"],
        format!(
            "Can't change the base branch of project \"repo\" to \"agent-one\": it is checked \
             out in the worktree at {holder}, which no agent holds, and git checks a branch out \
             in one place at a time. Pick another branch, or remove that worktree in the \
             project's worktree manager but keep its branch: untick the box that also deletes \
             the branch."
        )
    );
    assert_eq!(
        PathBuf::from(&holder).canonicalize().unwrap(),
        worktree.canonicalize().unwrap()
    );

    // The manager's removal, branch box unticked. A deleted agent's CLI may
    // still be stopping, which the manager answers with a 409 until it has.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let resp = reqwest::Client::new()
            .delete(format!(
                "http://{}/api/v1/projects/{project_id}/worktrees",
                f.addr
            ))
            .query(&[("path", holder.as_str()), ("delete_branch", "false")])
            .send()
            .await
            .unwrap();
        let status = resp.status();
        if status.is_success() {
            break;
        }
        let body = resp.text().await.unwrap_or_default();
        assert_eq!(status, reqwest::StatusCode::CONFLICT, "{body}");
        assert!(
            std::time::Instant::now() < deadline,
            "the manager never removed it: {body}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!worktree.exists());
    assert!(local_branch_exists(&f.repo, "agent-one"));

    change_base_succeeds(&f, &project_id, "agent-one").await;
}

/// An agent's worktree folder can vanish (the agent deleted it from inside, or its disk is not
/// mounted). git still counts the branch as checked out there, and the refusal still names the
/// agent. Deleting the agent with its worktree, branch box unticked, leaves git's registration,
/// since dux touches nothing of a worktree whose folder is not there, and says the worktree
/// manager unregisters it; that unregister frees the branch, and the retry then switches with
/// the branch kept.
#[tokio::test]
async fn an_agent_whose_worktree_folder_is_gone_is_named_and_the_manager_frees_the_branch() {
    let f = boot().await;
    let project_id = add_project(&f, Checkout::AsIs).await;
    let worktree = create_agent(&f, &project_id).await;
    std::fs::remove_dir_all(&worktree).unwrap();

    let mut ws = events_socket(&f).await;
    let resp = change_base(&f, &project_id, "agent-one").await;
    assert!(resp.status().is_success(), "got {}", resp.status());
    let frame = status_frame(&mut ws, "Can't change the base branch").await;
    assert!(
        frame["message"]
            .as_str()
            .unwrap()
            .contains("the worktree of agent \"agent-one\" has it checked out"),
        "{frame}"
    );

    delete_agent_and_wait(&f, "?delete_worktree=true&delete_branch=false").await;
    let deleted = status_frame(&mut ws, "Deleted").await;
    let said = deleted["message"].as_str().unwrap();
    assert!(
        said.contains("is not there") && said.contains("worktree manager"),
        "{deleted}"
    );
    let gone = worktree.to_string_lossy().into_owned();
    assert!(
        git(&f.repo, &["worktree", "list", "--porcelain"]).contains(&gone),
        "the delete leaves git's registration"
    );

    let resp = reqwest::Client::new()
        .delete(format!(
            "http://{}/api/v1/projects/{project_id}/worktrees",
            f.addr
        ))
        .query(&[("path", gone.as_str()), ("delete_branch", "false")])
        .send()
        .await
        .unwrap();
    let status = resp.status();
    assert!(
        status.is_success(),
        "{status}: {}",
        resp.text().await.unwrap_or_default()
    );
    assert!(!git(&f.repo, &["worktree", "list", "--porcelain"]).contains(&gone));
    assert!(local_branch_exists(&f.repo, "agent-one"));

    change_base_succeeds(&f, &project_id, "agent-one").await;
}
