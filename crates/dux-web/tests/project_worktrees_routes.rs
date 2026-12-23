//! End-to-end tests for the project worktree-manager routes against a real
//! router, a real git repository and real worktrees in a temp dir:
//!
//! - `GET    /api/v1/projects/:id/worktrees`:      the listing, now carrying the
//!   dirty flag and the holding agent's id.
//! - `DELETE /api/v1/projects/:id/worktrees?path=`: remove one managed worktree.
//! - `GET    /api/v1/projects/worktree-counts`:     per-project managed counts
//!   for the project picker's row labels.
//!
//! The delete route's refusals are the point of most of this file: a worktree an
//! agent is holding, and a worktree that is not a managed worktree of that
//! project, must both be refused at the ROUTE, not only in the UI.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::Router;
use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::{AppState, RouterParams, build_app};
use engine_tick::spawn_test_engine;

#[path = "support/git.rs"]
mod git_support;
use git_support::git;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

fn sample_session(id: &str, worktree: &str) -> dux_core::model::AgentSession {
    let n = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: Some("held-agent".to_string()),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: n,
        updated_at: n,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "held".to_string(),
            initial_branch: "held".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: worktree.to_string(),
        }),
    }
}

struct Fixture {
    addr: SocketAddr,
    tmp: dux_core::test_scratch::ScratchDir,
    worktree_ops: dux_core::worktree_ops::WorktreeOps,
    /// An adoptable, clean managed worktree.
    free: PathBuf,
    /// An adoptable managed worktree holding an untracked file.
    dirty: PathBuf,
    /// A managed worktree an agent (`s1`) is attached to.
    held: PathBuf,
    /// A worktree of the same repo that lives OUTSIDE dux's managed root.
    external: PathBuf,
}

/// Boot a server over a real repo (project `p1`, name `repo`) with three managed
/// worktrees plus one external one, and a single session holding `held`.
async fn boot() -> Fixture {
    boot_with_wait(None).await
}

async fn boot_with_wait(removal_wait_seconds: Option<u16>) -> Fixture {
    boot_with(removal_wait_seconds, ProjectTerminal::Default).await
}

/// What a project terminal opened on the fixture runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectTerminal {
    /// The configured default.
    Default,
    /// A shell that `cd`s into `free` and stays there; the test opens it.
    StandingInFree,
}

/// [`boot_with_wait`], with what a project terminal runs.
async fn boot_with(removal_wait_seconds: Option<u16>, terminal: ProjectTerminal) -> Fixture {
    boot_with_agents(removal_wait_seconds, terminal, |_| Vec::new()).await
}

/// A second project's folder under `root`, holding nothing but its own checkout.
fn make_solo_checkout(root: &Path) -> PathBuf {
    let solo = root.join("solo");
    std::fs::create_dir_all(&solo).expect("create the test directory");
    git(&solo, &["init", "-q", "-b", "main"]);
    git(&solo, &["config", "user.email", "t@example.com"]);
    git(&solo, &["config", "user.name", "Test"]);
    git(&solo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    solo
}

/// [`boot_with`], with the agents `agents` makes from the scratch root saved
/// beside `s1` before dux starts.
async fn boot_with_agents(
    removal_wait_seconds: Option<u16>,
    terminal: ProjectTerminal,
    agents: impl FnOnce(&Path) -> Vec<dux_core::model::AgentSession>,
) -> Fixture {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();

    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create the test directory");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);

    // Worktrees dux made live under `<worktrees_root>/<project name>/`, each
    // with its record; the external one is the person's.
    let paths = paths_in(&root);
    let managed = root.join("worktrees").join("repo");
    let free = managed.join("free");
    let dirty = managed.join("dirty");
    let held = managed.join("held");
    let external = root.join("outside").join("ext");
    for (path, branch) in [(&free, "free"), (&dirty, "dirty"), (&held, "held")] {
        dux_core::test_git::add_dux_worktree(&repo, branch, path, &paths.sessions_db_path, "p1");
    }
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "ext",
            external.to_string_lossy().as_ref(),
        ],
    );
    std::fs::write(dirty.join("scratch.txt"), "unsaved work").expect("write the test file");

    let solo = make_solo_checkout(&root);

    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "solo".to_string(),
                path: solo.to_string_lossy().into_owned(),
                name: Some("solo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: repo.to_string_lossy().into_owned(),
                name: Some("repo".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .create_session(&sample_session("s1", held.to_string_lossy().as_ref()))
            .expect("save the test agent");
        for agent in agents(&root) {
            store.create_session(&agent).expect("save the test agent");
        }
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    if let Some(secs) = removal_wait_seconds {
        engine.config.removal_wait_seconds = secs;
    }
    if terminal == ProjectTerminal::StandingInFree {
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            format!("cd '{}' && exec sleep 60", free.display()),
        ];
        engine.config.stop_programs_wait_seconds = 1;
    }
    let handle = spawn_test_engine(engine, &tmp);
    let worktree_ops = handle.worktree_ops().clone();
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    Fixture {
        addr,
        tmp,
        worktree_ops,
        free,
        dirty,
        held,
        external,
    }
}

fn header<'a>(headers: &'a reqwest::header::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

async fn delete_with_headers(
    addr: SocketAddr,
    project: &str,
    path: &Path,
    extra: &str,
) -> (u16, reqwest::header::HeaderMap, String) {
    let resp = reqwest::Client::new()
        .delete(format!(
            "http://{addr}/api/v1/projects/{project}/worktrees?path={}{extra}",
            path.to_string_lossy()
        ))
        .send()
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    (status, headers, resp.text().await.unwrap_or_default())
}

async fn list(addr: SocketAddr, project: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::get(format!("http://{addr}/api/v1/projects/{project}/worktrees"))
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap_or(serde_json::Value::Null);
    (status, body)
}

async fn delete(addr: SocketAddr, project: &str, path: &Path) -> (u16, String) {
    delete_with(addr, project, path, "").await
}

/// The delete reply body as JSON (the route answers 200 with a small document
/// reporting what happened to the branch).
fn reply(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("body is not JSON ({e}): {body}"))
}

/// The delete request with extra query, e.g. `"&delete_branch=true"`.
async fn delete_with(addr: SocketAddr, project: &str, path: &Path, extra: &str) -> (u16, String) {
    let resp = reqwest::Client::new()
        .delete(format!(
            "http://{addr}/api/v1/projects/{project}/worktrees?path={}{extra}",
            // Temp-dir paths are plain ASCII with slashes, which need no
            // percent-encoding inside a query value.
            path.to_string_lossy()
        ))
        .send()
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    (status, resp.text().await.unwrap_or_default())
}

/// Whether the repo still has a local branch by this name.
fn branch_exists(repo: &Path, branch: &str) -> bool {
    let out = dux_core::test_git::fixture_git()
        .args(["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .current_dir(repo)
        .output()
        .expect("run git");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line == branch)
}

fn entry<'a>(body: &'a serde_json::Value, branch: &str) -> &'a serde_json::Value {
    body["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .find(|e| e["branch_name"] == branch)
        .unwrap_or_else(|| panic!("no entry for {branch} in {body}"))
}

#[tokio::test]
async fn listing_reports_dirtiness_and_the_holding_agent() {
    let f = boot().await;
    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");

    let free = entry(&body, "free");
    assert_eq!(free["adoptable"], true);
    assert_eq!(free["dirty"], false, "a clean worktree is not dirty");
    assert!(free["agent_id"].is_null());

    let dirty = entry(&body, "dirty");
    assert_eq!(
        dirty["dirty"], true,
        "an untracked file must be reported as uncommitted work"
    );

    let held = entry(&body, "held");
    assert_eq!(held["adoptable"], false);
    assert_eq!(
        held["agent_id"], "s1",
        "an attached row must name the agent holding it so the UI can point there"
    );
}

/// The project's worktrees dux did not make come in a list of their own, never
/// among dux's, each with its home-shortened path, its branch and, when it
/// cannot take an agent, why: a worktree with no branch, one whose folder is
/// gone, and one an agent already works in. The project's own checkout is not
/// among them: nobody can start an agent in it there, and it is not a worktree
/// the person added.
#[tokio::test]
async fn the_persons_own_worktrees_are_listed_apart_with_why_one_cannot_take_an_agent() {
    let f = boot_with_agents(None, ProjectTerminal::Default, |root| {
        let mine = root.join("outside").join("mine");
        let mut agent = sample_session("x1", mine.to_string_lossy().as_ref());
        agent.title = Some("api-hotfix".to_string());
        agent.workspace =
            dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "mine".to_string(),
                initial_branch: "mine".to_string(),
                worktree_path: mine.to_string_lossy().into_owned(),
            });
        vec![agent]
    })
    .await;
    let repo = f.tmp.path().join("repo");
    let outside = f.tmp.path().join("outside");
    let (detached, gone, mine) = (
        outside.join("detached"),
        outside.join("gone"),
        outside.join("mine"),
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            detached.to_string_lossy().as_ref(),
        ],
    );
    for (path, branch) in [(&gone, "gone"), (&mine, "mine")] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_string_lossy().as_ref(),
            ],
        );
    }
    std::fs::remove_dir_all(&gone).expect("remove the test folder");

    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    let persons = body["persons"].as_array().expect("persons array");
    // Git names a worktree by its resolved path, the only spelling dux has for
    // one the person made outside dux's folders, so rows are found by that.
    let named_by_git = |path: &Path| {
        std::fs::canonicalize(path.parent().expect("a parent folder"))
            .expect("resolve the test folder")
            .join(path.file_name().expect("a folder name"))
    };
    let row = |path: &Path| {
        let named = named_by_git(path);
        persons
            .iter()
            .find(|row| row["worktree_path"] == named.to_string_lossy().as_ref())
            .unwrap_or_else(|| panic!("no row for {} in {body}", named.display()))
    };
    let ext = row(&f.external);
    assert_eq!(ext["branch"], "ext");
    assert_eq!(ext["branch_name"], "ext");
    assert!(ext["unavailable"].is_null(), "{ext}");
    assert!(ext["agent_id"].is_null(), "{ext}");
    assert_eq!(
        ext["worktree_label"],
        named_by_git(&f.external).to_string_lossy().as_ref(),
        "outside any home, the label is the path"
    );
    assert!(
        persons
            .iter()
            .all(|row| row["worktree_path"] != repo.to_string_lossy().as_ref()),
        "the project's own checkout is not one of the person's worktrees: {body}"
    );
    assert!(row(&detached)["branch"].is_null());
    assert_eq!(row(&detached)["unavailable"]["kind"], "no_branch");
    assert_eq!(row(&gone)["unavailable"]["kind"], "folder_gone");
    let held = row(&mine);
    assert_eq!(held["agent_id"], "x1");
    assert_eq!(held["unavailable"]["kind"], "held_by_agent");
    assert_eq!(held["unavailable"]["name"], "api-hotfix");
    assert!(
        body["entries"]
            .as_array()
            .expect("entries array")
            .iter()
            .all(|entry| persons
                .iter()
                .all(|row| row["worktree_path"] != entry["worktree_path"])),
        "no worktree of the person's is among dux's: {body}"
    );
}

/// A worktree inside one of dux's, under a name an older dux could have given
/// its folder, is one dux cannot tell it made: the listing says so, with its
/// uncommitted files counted, never offers it for adoption, and the delete
/// refuses it unless the request says the person was told, and then keeps its
/// branch whatever the branch box said.
/// A project with nothing but its own checkout has no worktree of the person's.
#[tokio::test]
async fn a_project_with_only_its_own_checkout_lists_no_worktree_of_the_persons() {
    let f = boot().await;
    let (status, body) = list(f.addr, "solo").await;
    assert_eq!(status, 200, "got {body}");
    assert_eq!(body["persons"], serde_json::json!([]), "got {body}");
}

/// A worktree reached through a link into dux's folder is one dux cannot
/// tell who made that the manager does not remove: it comes in a list of its
/// own, saying why dux cannot tell, never among dux's or the person's, and a
/// delete of it removes nothing.
#[tokio::test]
async fn a_worktree_reached_through_a_link_is_listed_apart_and_not_removed() {
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    let linked = f.tmp.path().join("outside").join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_string_lossy().as_ref(),
        ],
    );
    let moved = f.tmp.path().join("worktrees").join("repo").join("linked");
    std::fs::rename(&linked, &moved).expect("move the test worktree");
    std::os::unix::fs::symlink(&moved, &linked).expect("link the test worktree");
    let moved = std::fs::canonicalize(&moved).expect("resolve the test worktree");

    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    let unknown = body["unknown"].as_array().expect("unknown array");
    let row = unknown
        .iter()
        .find(|row| row["worktree_path"] == moved.to_string_lossy().as_ref())
        .unwrap_or_else(|| panic!("no row for {} in {body}", moved.display()));
    assert_eq!(row["maker_doubt"], "through_link");
    assert_eq!(row["unavailable"]["kind"], "maker_unknown");
    assert_eq!(row["unavailable"]["doubt"], "through_link");
    for list in ["entries", "persons"] {
        assert!(
            body[list]
                .as_array()
                .expect("an array")
                .iter()
                .all(|row| row["branch_name"] != "linked"),
            "not in {list}: {body}"
        );
    }

    let (status, body) = delete_with(f.addr, "p1", &moved, "&maker_unknown=true").await;
    assert_ne!(status, 200, "nothing is removed: {body}");
    assert!(moved.is_dir());
    assert!(branch_exists(&repo, "linked"));
}

#[tokio::test]
async fn a_worktree_dux_cannot_tell_it_made_is_listed_as_such_and_removed_keeping_its_branch() {
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    let nested = f.free.join("feature-x");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature-x",
            nested.to_string_lossy().as_ref(),
        ],
    );
    std::fs::write(nested.join("one.txt"), "1").expect("write the test file");
    std::fs::write(nested.join("two.txt"), "2").expect("write the test file");

    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    assert_eq!(entry(&body, "free")["maker"], "dux");
    let unknown = entry(&body, "feature-x");
    assert_eq!(unknown["maker"], "unknown");
    assert_eq!(unknown["maker_doubt"], "in_dux_folder");
    assert_eq!(unknown["adoptable"], false);
    assert_eq!(unknown["uncommitted_files"], 2);

    let (status, body) = delete_with(f.addr, "p1", &nested, "&delete_branch=true").await;
    assert_eq!(status, 409, "asked as dux's own, it is refused: {body}");
    assert!(
        body.contains("cannot tell whether you or dux made"),
        "{body}"
    );
    assert!(nested.join("one.txt").exists());

    let (status, body) = delete_with(
        f.addr,
        "p1",
        &nested,
        "&delete_branch=true&maker_unknown=true",
    )
    .await;
    assert_eq!(status, 200, "got {body}");
    assert!(reply(&body)["branch"].is_null(), "no branch delete: {body}");
    assert!(!nested.exists());
    assert!(branch_exists(&repo, "feature-x"), "its branch is kept");
}

/// The listing says of each worktree dux made whether this project removes it, and why not,
/// and of one whose folder is gone that it is; the removals do as the listing says.
#[tokio::test]
async fn the_listing_says_which_worktrees_dux_made_are_removed_here_and_which_folders_are_gone() {
    let f = boot().await;
    let root = f.tmp.path();
    let repo = root.join("repo");
    let db = paths_in(root).sessions_db_path;
    let former = dux_core::test_git::add_dux_worktree(
        &repo,
        "former",
        &root.join("worktrees").join("old-name").join("former"),
        &db,
        "p1",
    );
    let theirs = dux_core::test_git::add_dux_worktree(
        &repo,
        "theirs",
        &root.join("worktrees").join("solo").join("theirs"),
        &db,
        "solo",
    );
    let gone = root.join("worktrees").join("repo").join("gone");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "gone",
            gone.to_string_lossy().as_ref(),
        ],
    );
    std::fs::remove_dir_all(&gone).expect("delete the folder by hand");

    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    let former_row = entry(&body, "former");
    assert_eq!(former_row["maker"], "dux", "{former_row}");
    assert_eq!(former_row["removal"], "offered", "{former_row}");
    assert_eq!(former_row["adoptable"], false, "{former_row}");
    assert!(former_row["note"].is_null(), "{former_row}");
    let theirs_row = entry(&body, "theirs");
    assert_eq!(theirs_row["maker"], "dux", "{theirs_row}");
    assert_eq!(theirs_row["removal"], "elsewhere", "{theirs_row}");
    assert_eq!(
        theirs_row["note"],
        serde_json::json!([
            "dux made it for project ",
            {"name": "solo", "quoted": false},
            ", so remove it from that project's worktrees."
        ])
    );
    let gone_row = entry(&body, "gone");
    assert_eq!(gone_row["maker"], "unknown", "{gone_row}");
    assert_eq!(gone_row["folder"], "gone", "{gone_row}");
    assert_eq!(gone_row["removal"], "offered", "{gone_row}");

    let (status, said) = delete(f.addr, "p1", &theirs).await;
    assert_eq!(status, 409, "another project's worktree is refused: {said}");
    assert!(said.contains("dux made it for project"), "{said}");
    assert!(theirs.is_dir());

    let (status, said) = delete(f.addr, "p1", &former).await;
    assert_eq!(status, 200, "got {said}");
    assert!(!former.exists());

    let (status, said) = delete_with(f.addr, "p1", &gone, "&maker_unknown=true").await;
    assert_eq!(status, 200, "got {said}");
    let (_, body) = list(f.addr, "p1").await;
    assert!(
        body["entries"]
            .as_array()
            .expect("entries array")
            .iter()
            .all(|row| row["branch_name"] != "gone" && row["branch_name"] != "former"),
        "{body}"
    );
    assert!(branch_exists(&repo, "gone"), "its branch is kept");
}

#[tokio::test]
async fn deleting_an_adoptable_worktree_removes_it_from_disk_and_from_git() {
    let f = boot().await;
    assert!(f.free.exists());
    let (status, body) = delete(f.addr, "p1", &f.free).await;
    assert_eq!(status, 200, "got {body}");
    assert!(
        reply(&body)["branch"].is_null(),
        "no branch deletion was asked for, so the reply claims nothing: {body}"
    );
    assert!(!f.free.exists(), "the worktree directory must be gone");

    // Gone from the listing too, which also proves git's registry was updated
    // rather than the directory merely unlinked.
    let (_, body) = list(f.addr, "p1").await;
    assert!(
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["branch_name"] != "free"),
        "the removed worktree must be gone from the listing: {body}"
    );
}

#[tokio::test]
async fn deleting_a_worktree_does_not_delete_its_branch() {
    // The user asked to remove a WORKTREE. Deleting the branch is a second act
    // of destruction (`git branch -D` force-deletes unmerged commits), so the
    // route must not do it.
    let f = boot().await;
    let (status, body) = delete(f.addr, "p1", &f.free).await;
    assert_eq!(status, 200, "got {body}");
    let out = dux_core::test_git::fixture_git()
        .args(["branch", "--list", "free"])
        .current_dir(f.tmp.path().join("repo"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("free"),
        "the branch must survive the worktree removal"
    );
}

#[tokio::test]
async fn deleting_a_worktree_with_delete_branch_removes_the_branch_too() {
    // The other half of the same journey: the manager's confirmation carries a
    // checkbox, and when the user leaves it on the branch goes with the
    // worktree. Without this a deleted worktree leaves its branch behind, and
    // recreating an agent under that name fails with "branch already exists".
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    assert!(branch_exists(&repo, "free"));

    let (status, body) = delete_with(f.addr, "p1", &f.free, "&delete_branch=true").await;

    assert_eq!(status, 200, "got {body}");
    let branch = &reply(&body)["branch"];
    assert_eq!(branch["name"], "free", "got {body}");
    assert_eq!(
        branch["outcome"], "deleted",
        "the reply must report the OUTCOME, which is what the toast reads: {body}"
    );
    assert!(!f.free.exists(), "the worktree directory must be gone");
    assert!(
        !branch_exists(&repo, "free"),
        "the branch must be gone when the request asked for it"
    );
}

#[tokio::test]
async fn deleting_a_worktree_reports_a_branch_git_refused_to_delete() {
    // `git branch -D` does not only fail when the branch is already gone: it
    // also refuses a branch that is CHECKED OUT somewhere. The route used to
    // answer a bare 204 and the client toasted "and deleted its branch" off its
    // own checkbox, which is the exact opposite of what happened. The reply now
    // carries the outcome, and the branch really does survive.
    //
    // The state is built deterministically with plumbing: pointing the source
    // checkout's HEAD at `free` is what makes git refuse, and it is the same
    // refusal a user reaches by having the branch checked out elsewhere.
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/free"]);

    let (status, headers, body) =
        delete_with_headers(f.addr, "p1", &f.free, "&delete_branch=true").await;

    assert_eq!(status, 422, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("refused")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::DONE_HEADER),
        Some("worktree")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::FIELD_HEADER),
        Some("delete_branch")
    );
    let parsed = reply(&body);
    assert_eq!(parsed["error"], "refused", "got {body}");
    let branch = &parsed["branch"];
    assert_eq!(branch["name"], "free", "got {body}");
    assert_eq!(branch["outcome"], "refused", "got {body}");
    assert!(
        branch["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("free"),
        "git's own reason must reach the client: {body}"
    );
    assert!(
        !f.free.exists(),
        "the worktree still goes; only the branch deletion was refused"
    );
    assert!(
        branch_exists(&repo, "free"),
        "the refused branch is still there, which is what the reply now says"
    );
}

#[tokio::test]
async fn deleting_a_worktree_with_delete_branch_false_keeps_the_branch() {
    // An explicit `false` must behave exactly like the absent parameter, or the
    // checkbox has no off position.
    let f = boot().await;
    let repo = f.tmp.path().join("repo");

    let (status, body) = delete_with(f.addr, "p1", &f.free, "&delete_branch=false").await;

    assert_eq!(status, 200, "got {body}");
    assert!(
        reply(&body)["branch"].is_null(),
        "nothing was attempted, so the reply reports no branch outcome: {body}"
    );
    assert!(branch_exists(&repo, "free"), "the branch must survive");
}

#[tokio::test]
async fn deleting_a_detached_worktree_with_delete_branch_still_works() {
    // Detaching HEAD inside a worktree is an ordinary thing to do, and the
    // client sends no `delete_branch` for such a row. A request that asks for it
    // anyway (a hand-written one, a stale tab) must not be an error: there is
    // simply no branch to delete, so the worktree goes and nothing else does.
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    // The real path, the one git lists the worktree by (macOS reaches the temp
    // folder through a symlink).
    let loose = f
        .tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("worktrees")
        .join("repo")
        .join("loose");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            loose.to_string_lossy().as_ref(),
        ],
    );
    dux_core::test_git::record_dux_worktree(
        &f.tmp.path().join("sessions.sqlite3"),
        "p1",
        &loose,
        None,
    );

    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    let detached = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["worktree_path"].as_str() == Some(loose.to_string_lossy().as_ref()))
        .unwrap_or_else(|| panic!("no entry for the detached worktree in {body}"));
    assert!(
        detached["branch"].is_null(),
        "a detached worktree has no branch: {detached}"
    );

    let (status, body) = delete_with(f.addr, "p1", &loose, "&delete_branch=true").await;

    assert_eq!(status, 200, "got {body}");
    assert!(
        reply(&body)["branch"].is_null(),
        "a detached worktree has no branch, so nothing is claimed: {body}"
    );
    assert!(!loose.exists(), "the worktree directory must be gone");
    assert!(
        branch_exists(&repo, "main"),
        "nothing else may be deleted in its place"
    );
}

#[tokio::test]
async fn the_listing_publishes_the_real_branch_so_the_checkbox_knows_it_exists() {
    // The row label falls back to "detached <sha>" for a branchless worktree, so
    // the client cannot tell a branch from a label. `branch` is the real answer,
    // and it is what decides whether the delete confirmation offers a checkbox.
    let f = boot().await;
    let (status, body) = list(f.addr, "p1").await;
    assert_eq!(status, 200, "got {body}");
    assert_eq!(entry(&body, "free")["branch"], "free");
}

#[tokio::test]
async fn deleting_an_attached_worktree_is_refused() {
    // Defence in depth: the UI offers no delete on an attached row, but the
    // route must refuse it too. Deleting a worktree from under a live agent
    // leaves a broken session; deleting the agent is the supported route.
    let f = boot().await;
    let (status, headers, body) = delete_with_headers(f.addr, "p1", &f.held, "").await;
    assert_eq!(status, 409, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("in-the-way")
    );
    let parsed = reply(&body);
    assert_eq!(parsed["error"], "in-the-way", "got {body}");
    assert!(f.held.exists(), "the attached worktree must survive");
}

#[tokio::test]
async fn deleting_a_worktree_outside_the_project_is_refused() {
    let f = boot().await;
    // A real worktree of the same repo, but not under dux's managed root: not
    // dux's to remove.
    let (status, headers, body) = delete_with_headers(f.addr, "p1", &f.external, "").await;
    assert_eq!(status, 404, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("unknown")
    );
    assert_eq!(
        header(&headers, dux_core::answer::SUBJECT_HEADER),
        Some("worktree")
    );
    let parsed = reply(&body);
    assert_eq!(parsed["error"], "unknown", "got {body}");
    let message = parsed["message"].as_str().unwrap();
    assert!(
        message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
        "got {body}"
    );
    assert!(
        parsed["segments"].as_array().is_some_and(|segs| segs
            .iter()
            .any(|s| s["name"] == f.external.to_string_lossy().as_ref())),
        "got {body}"
    );
    assert!(f.external.exists());

    // And a path that is not a worktree at all.
    let (status, headers, body) = delete_with_headers(
        f.addr,
        "p1",
        Path::new("/tmp/definitely-not-a-worktree"),
        "",
    )
    .await;
    assert_eq!(status, 404, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("unknown")
    );
    assert_eq!(
        header(&headers, dux_core::answer::SUBJECT_HEADER),
        Some("worktree")
    );
    assert_eq!(reply(&body)["error"], "unknown", "got {body}");
}

#[tokio::test]
async fn deleting_under_an_unknown_project_is_404() {
    let f = boot().await;
    let (status, headers, body) = delete_with_headers(f.addr, "nope", &f.free, "").await;
    assert_eq!(status, 404, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("unknown")
    );
    assert_eq!(
        header(&headers, dux_core::answer::SUBJECT_HEADER),
        Some("project")
    );
    assert_eq!(reply(&body)["error"], "unknown", "got {body}");
    assert!(f.free.exists());
}

#[tokio::test]
async fn deleting_without_a_path_is_400() {
    let f = boot().await;
    let resp = reqwest::Client::new()
        .delete(format!("http://{}/api/v1/projects/p1/worktrees", f.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 400);
    assert_eq!(
        header(resp.headers(), dux_core::answer::REASON_HEADER),
        Some("invalid")
    );
    assert_eq!(
        header(resp.headers(), dux_core::client::stated::FIELD_HEADER),
        Some("path")
    );
    let body = resp.text().await.unwrap();
    assert_eq!(reply(&body)["error"], "invalid", "got {body}");

    let bad = reqwest::Client::new()
        .delete(format!(
            "http://{}/api/v1/projects/p1/worktrees?delete_branch=maybe",
            f.addr
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status().as_u16(), 400);
    assert_eq!(
        header(bad.headers(), dux_core::answer::REASON_HEADER),
        Some("invalid")
    );
    let bad_body = bad.text().await.unwrap();
    assert_eq!(reply(&bad_body)["error"], "invalid", "got {bad_body}");
}

#[tokio::test]
async fn deleting_a_worktree_held_past_the_wait_answers_409_in_the_way() {
    let f = boot_with_wait(Some(1)).await;
    let _hold = f
        .worktree_ops
        .hold(&f.free, dux_core::worktree_ops::WorktreeOpKind::EditorWrite)
        .expect("hold worktree");
    let (status, headers, body) = delete_with_headers(f.addr, "p1", &f.free, "").await;
    assert_eq!(status, 409, "got {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("in-the-way")
    );
    let parsed = reply(&body);
    assert_eq!(parsed["error"], "in-the-way", "got {body}");
    let message = parsed["message"].as_str().unwrap();
    assert!(
        message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
        "got {body}"
    );
    assert!(
        parsed["segments"]
            .as_array()
            .is_some_and(|segs| segs.iter().any(|s| s["name"]
                .as_str()
                .is_some_and(|n| n.ends_with("/worktrees/repo/free")))),
        "expected worktree path chip in segments: {body}"
    );
    assert!(f.free.exists(), "held worktree must survive");
}

/// Open the project terminal that stands in `free`, then ask the manager to
/// remove `free` until it answers with the question about that terminal's
/// program.
async fn question_about_free(f: &Fixture) -> serde_json::Value {
    let opened = reqwest::Client::new()
        .post(format!("http://{}/api/v1/projects/p1/terminals", f.addr))
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("open the terminal");
    assert!(
        opened.status().is_success(),
        "{}",
        opened.text().await.unwrap_or_default()
    );
    let want = f.free.canonicalize().expect("the free worktree resolves");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (status, body) = delete(f.addr, "p1", &f.free).await;
        let parsed = reply(&body);
        if status == 409 && parsed["ask"]["kind"] == "stop_programs" {
            return parsed;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the shell never stood in {} ({status}: {body})",
            want.display()
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// A program dux started under a terminal stands in a free worktree: the
/// manager's delete answers with the question in `ask`, naming the program, and
/// sending that answer back stops exactly it and removes the worktree.
#[tokio::test]
async fn a_program_in_a_worktree_is_asked_about_and_stopping_it_removes_the_worktree() {
    let f = boot_with(None, ProjectTerminal::StandingInFree).await;
    let client = reqwest::Client::new();
    let question = question_about_free(&f).await;
    assert_eq!(question["error"], "in-the-way", "{question}");
    let target = &question["ask"]["target"];
    let programs = target["programs"].as_array().expect("programs");
    assert_eq!(programs.len(), 1, "{question}");
    assert_eq!(programs[0]["command"], "sleep", "{question}");
    assert!(
        programs[0]["start_time"].is_string(),
        "a start time a browser can hold: {question}"
    );
    assert!(f.free.exists(), "nothing removed before the answer");

    let answered = client
        .post(format!(
            "http://{}/api/v1/projects/p1/worktrees/stop-programs",
            f.addr
        ))
        .json(&serde_json::json!({
            "asked": target["asked"],
            "folder": target["folder"],
            "delete_branch": target["delete_branch"],
            "programs": target["programs"],
        }))
        .send()
        .await
        .expect("answer the question");
    let status = answered.status().as_u16();
    let body = answered.text().await.unwrap_or_default();
    assert_eq!(status, 200, "{body}");
    assert!(reply(&body)["key"].is_string(), "the busy's key: {body}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while f.free.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the worktree was never removed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A browser's events socket, once the server said it is connected.
async fn connect_events(addr: SocketAddr) -> ClientWs {
    use futures_util::StreamExt;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .expect("open the events socket");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(std::time::Duration::from_millis(500), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"connected\"")
        {
            return ws;
        }
    }
    panic!("never received the connected frame");
}

/// For each of `picks`, the first frame it accepts within the window, parsed,
/// whatever order they arrive in: status frames and cleared-status frames
/// travel on separate channels, so neither is promised to come first.
async fn frames(
    ws: &mut ClientWs,
    picks: &[&dyn Fn(&serde_json::Value) -> bool],
) -> Vec<Option<serde_json::Value>> {
    use futures_util::StreamExt;
    let mut found = vec![None; picks.len()];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while found.iter().any(Option::is_none) && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(std::time::Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
        {
            for (pick, slot) in picks.iter().zip(found.iter_mut()) {
                if slot.is_none() && pick(&v) {
                    *slot = Some(v.clone());
                }
            }
        }
    }
    found
}

/// The run and turn a settle announced under `key` carries, when `key`
/// announces a settle of the worktree at `folder`.
fn settle_of(key: &str, folder: &str) -> Option<(String, u64)> {
    let rest = key.strip_prefix("stop-programs-settled:")?;
    let (run, rest) = rest.split_once(':')?;
    let (turn, settled) = rest.split_once(':')?;
    if settled != folder {
        return None;
    }
    Some((run.to_string(), turn.parse().ok()?))
}

/// Whether the process is still running, not a zombie waiting to be reaped.
fn is_running(pid: u64) -> bool {
    let listed = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let state = String::from_utf8_lossy(&listed.stdout);
    let state = state.trim();
    !state.is_empty() && !state.starts_with('Z')
}

/// Keeping a worktree that is already gone says so rather than claiming it
/// was kept, and every other browser hears the question is settled, so the
/// dialog it may still show closes.
#[tokio::test]
async fn keeping_a_gone_worktree_tells_the_truth_and_settles_the_question_everywhere() {
    let f = boot().await;
    let mut other = connect_events(f.addr).await;
    let gone = f.tmp.path().join("gone-worktree");
    let folder = gone.to_string_lossy().into_owned();
    let answered = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/p1/worktrees/keep",
            f.addr
        ))
        .json(&serde_json::json!({
            "asked": { "run": "another-run", "turn": 1 },
            "folder": folder,
        }))
        .send()
        .await
        .expect("keep");
    assert_eq!(answered.status().as_u16(), 200);

    let heard = frames(
        &mut other,
        &[
            &|v| {
                v["event"] == "status_cleared"
                    && v["key"]
                        .as_str()
                        .is_some_and(|key| settle_of(key, &folder).is_some())
            },
            &|v| v["event"] == "status" && v["tone"] != "busy",
        ],
    )
    .await;
    assert!(
        heard[0].is_some(),
        "the other browser never heard the question settled"
    );
    let said = heard[1].as_ref().expect("the keep's final");
    let message = said["message"].as_str().unwrap_or_default();
    assert!(message.contains("is already gone"), "{said}");
    assert!(!message.starts_with("Kept"), "{said}");
}

/// What the server says about the question `asked` names, about `folder` of
/// project `project`: the status and the JSON answer.
async fn standing(
    addr: SocketAddr,
    project: &str,
    folder: &str,
    asked: &serde_json::Value,
) -> (u16, serde_json::Value) {
    let turn = asked["turn"].to_string();
    let resp = reqwest::Client::new()
        .get(format!(
            "http://{addr}/api/v1/projects/{project}/worktrees/stop-programs/standing"
        ))
        .query(&[
            ("folder", folder),
            ("run", asked["run"].as_str().unwrap_or_default()),
            ("turn", turn.as_str()),
        ])
        .send()
        .await
        .expect("ask whether the question stands");
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(serde_json::Value::Null))
}

/// The worktree manager settles the question about a worktree when it admits
/// its removal and only then asks the new one: a connected page hears that
/// settle as one from before the question, and a page back from a lost
/// connection learns the question stands. Keeping it settles it for both, a
/// stop answering it afterwards is refused and stops nothing, and a question
/// dux cannot place is said to be unknown.
#[tokio::test]
async fn a_question_asked_after_a_settle_stands_until_a_later_one_settles_it() {
    let f = boot_with(None, ProjectTerminal::StandingInFree).await;
    let mut page = connect_events(f.addr).await;
    let question = question_about_free(&f).await;
    let target = question["ask"]["target"].clone();
    let asked = target["asked"].clone();
    let folder = target["folder"].as_str().expect("the folder").to_string();
    let turn = asked["turn"].as_u64().expect("a turn");
    // The admission settles the folder as the delete request spelled it; the
    // question names it as the filesystem resolves it, which differs when the
    // temporary folder sits behind a symbolic link (macOS).
    let requested = f.free.to_string_lossy().into_owned();

    let admitted = frames(
        &mut page,
        &[&|v| {
            v["event"] == "status_cleared"
                && v["key"]
                    .as_str()
                    .is_some_and(|key| settle_of(key, &requested).is_some())
        }],
    )
    .await;
    let key = admitted[0].as_ref().expect("the admission's settle")["key"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let (run, settled_at) = settle_of(&key, &requested).expect("a settle of the folder");
    assert_eq!(run, asked["run"].as_str().unwrap_or_default());
    assert!(
        settled_at < turn,
        "the admission's settle ({settled_at}) comes after the question ({turn})"
    );
    assert_eq!(
        standing(f.addr, "p1", &folder, &asked).await,
        (200, serde_json::json!({ "standing": "stands" })),
        "the settle from before the question closed it"
    );

    let kept = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/p1/worktrees/keep",
            f.addr
        ))
        .json(&serde_json::json!({ "asked": asked, "folder": folder }))
        .send()
        .await
        .expect("keep");
    assert_eq!(kept.status().as_u16(), 200);
    let heard = frames(
        &mut page,
        &[&|v| {
            v["event"] == "status_cleared"
                && v["key"]
                    .as_str()
                    .and_then(|key| settle_of(key, &folder))
                    .is_some_and(|(_, at)| at > turn)
        }],
    )
    .await;
    assert!(
        heard[0].is_some(),
        "the connected page never heard the keep"
    );
    assert_eq!(
        standing(f.addr, "p1", &folder, &asked).await,
        (200, serde_json::json!({ "standing": "settled" })),
    );

    let stopped = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/projects/p1/worktrees/stop-programs",
            f.addr
        ))
        .json(&serde_json::json!({
            "asked": asked,
            "folder": target["folder"],
            "delete_branch": target["delete_branch"],
            "programs": target["programs"],
        }))
        .send()
        .await
        .expect("answer the settled question");
    let status = stopped.status().as_u16();
    let body = stopped.text().await.unwrap_or_default();
    assert!(!(200..300).contains(&status), "{status}: {body}");
    assert!(
        reply(&body)["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("Nothing was stopped or deleted: the question about")),
        "{body}"
    );
    let pid = target["programs"][0]["pid"].as_u64().expect("a pid");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(is_running(pid), "the refused stop signalled the program");
    assert!(f.free.exists(), "the refused stop deleted the worktree");

    let elsewhere = serde_json::json!({ "run": "another-run", "turn": turn });
    assert_eq!(
        standing(f.addr, "p1", &folder, &elsewhere).await,
        (200, serde_json::json!({ "standing": "unknown" })),
    );
}

/// Both answers to a question settled since it was asked, Stop and Keep, are
/// refused as `changed`; the refused Keep settles nothing, so a question asked
/// after that settle still stands.
#[tokio::test]
async fn answers_to_a_settled_question_are_refused_and_a_refused_keep_settles_nothing() {
    let f = boot_with(None, ProjectTerminal::StandingInFree).await;
    let client = reqwest::Client::new();
    let keep = format!("http://{}/api/v1/projects/p1/worktrees/keep", f.addr);
    let question = question_about_free(&f).await;
    let target = question["ask"]["target"].clone();
    let asked = target["asked"].clone();
    let folder = target["folder"].as_str().expect("the folder").to_string();
    let turn = asked["turn"].as_u64().expect("a turn");

    let kept = client
        .post(&keep)
        .json(&serde_json::json!({ "asked": asked, "folder": folder }))
        .send()
        .await
        .expect("keep");
    assert_eq!(kept.status().as_u16(), 200);

    let newer = question_about_free(&f).await["ask"]["target"]["asked"].clone();
    assert!(
        newer["turn"].as_u64().expect("a turn") > turn,
        "the second question is not newer: {newer}"
    );
    let stop = client
        .post(format!(
            "http://{}/api/v1/projects/p1/worktrees/stop-programs",
            f.addr
        ))
        .json(&serde_json::json!({
            "asked": asked,
            "folder": folder,
            "delete_branch": target["delete_branch"],
            "programs": target["programs"],
        }))
        .send()
        .await
        .expect("stop");
    let late_keep = client
        .post(&keep)
        .json(&serde_json::json!({ "asked": asked, "folder": folder }))
        .send()
        .await
        .expect("keep the settled question");
    for refused in [stop, late_keep] {
        assert_eq!(refused.status().as_u16(), 409);
        assert_eq!(
            refused
                .headers()
                .get("x-dux-reason")
                .and_then(|value| value.to_str().ok()),
            Some("changed")
        );
        assert_eq!(
            refused
                .headers()
                .get("x-dux-subject")
                .and_then(|value| value.to_str().ok()),
            Some("worktree")
        );
    }
    assert_eq!(
        standing(f.addr, "p1", &folder, &newer).await,
        (200, serde_json::json!({ "standing": "stands" })),
        "the refused keep settled a newer question"
    );
}

/// The standing route answers like its neighbours: an unknown project is a
/// 404 naming the project, and an overlong folder is refused.
#[tokio::test]
async fn the_standing_route_refuses_what_its_neighbours_refuse() {
    let f = boot().await;
    let asked = serde_json::json!({ "run": "r", "turn": 1 });
    let (status, body) = standing(f.addr, "nope", "/w/agent", &asked).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"], "unknown", "{body}");
    let long = format!("/{}", "a".repeat(5000));
    let (status, body) = standing(f.addr, "p1", &long, &asked).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "invalid", "{body}");
    let (status, body) = standing(f.addr, "p1", "", &asked).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "invalid", "{body}");
    let long_run = serde_json::json!({ "run": "r".repeat(5000), "turn": 1 });
    let (status, body) = standing(f.addr, "p1", "/w/agent", &long_run).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"], "invalid", "{body}");
}

/// The routes that stop and that keep hold their inputs to the limits the
/// standing route has: an empty folder and an overlong run are refused.
#[tokio::test]
async fn the_stop_and_keep_routes_refuse_an_empty_folder_and_an_overlong_run() {
    let f = boot().await;
    let client = reqwest::Client::new();
    let stop = format!(
        "http://{}/api/v1/projects/p1/worktrees/stop-programs",
        f.addr
    );
    let keep = format!("http://{}/api/v1/projects/p1/worktrees/keep", f.addr);
    let fine = serde_json::json!({ "run": "r", "turn": 1 });
    let long = serde_json::json!({ "run": "r".repeat(5000), "turn": 1 });
    for (asked, folder, field) in [(&fine, "", "folder"), (&long, "/w/agent", "run")] {
        for (url, body) in [
            (
                &stop,
                serde_json::json!({
                    "asked": asked, "folder": folder, "delete_branch": false, "programs": [],
                }),
            ),
            (
                &keep,
                serde_json::json!({ "asked": asked, "folder": folder }),
            ),
        ] {
            let response = client.post(url).json(&body).send().await.expect("post");
            assert_eq!(response.status().as_u16(), 400, "{url} {field}");
            let body: serde_json::Value = response.json().await.expect("json");
            assert_eq!(body["error"], "invalid", "{url} {field}: {body}");
        }
    }
}

#[tokio::test]
async fn worktree_counts_reports_every_project() {
    let f = boot().await;
    let resp = reqwest::get(format!("http://{}/api/v1/projects/worktree-counts", f.addr))
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    // Three managed worktrees; the external one and the source checkout are not
    // counted, because neither is something the manager can show.
    assert_eq!(body["counts"]["p1"], 3, "got {body}");
    assert!(f.dirty.exists());
}

async fn delete_leftover_with_headers(
    addr: SocketAddr,
    path: &Path,
    branches: &[&str],
) -> (u16, reqwest::header::HeaderMap, serde_json::Value) {
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/projects/p1/leftover-folders/delete"
        ))
        .json(&serde_json::json!({
            "path": path.to_string_lossy(),
            "delete_branches": branches,
        }))
        .send()
        .await
        .expect("send the request");
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    (
        status,
        headers,
        resp.json().await.unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn a_folder_a_removal_left_behind_is_listed_and_deleted_with_its_branch() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("SKIPPED: root can empty a directory with no write permission");
        return;
    }
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    // Something git cannot empty: its removal unregisters the worktree and
    // leaves the folder.
    let held = f.free.join(".astro");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("lock"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (status, headers, body) =
        delete_with_headers(f.addr, "p1", &f.free, "&delete_branch=true").await;
    assert_eq!(status, 500, "the removal could not finish: {body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("failed")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::DONE_HEADER),
        Some("registration")
    );
    let parsed = reply(&body);
    assert_eq!(parsed["error"], "failed", "{body}");
    let message = parsed["message"].as_str().unwrap();
    assert!(
        message.chars().next().is_some_and(char::is_uppercase)
            && message.ends_with('.')
            && message.contains("worktree manager"),
        "{body}"
    );
    assert!(
        parsed["segments"].as_array().is_some_and(|segs| {
            segs.iter().any(|s| {
                s["name"]
                    .as_str()
                    .is_some_and(|n| n.ends_with("/worktrees/repo/free"))
            }) && segs.iter().any(|s| s["name"] == "free")
        }),
        "expected folder and kept-branch chips in segments: {body}"
    );
    assert!(
        branch_exists(&repo, "free"),
        "the branch is kept with the folder"
    );

    let (_, listing) = list(f.addr, "p1").await;
    let leftovers = listing["leftovers"].as_array().expect("leftovers array");
    assert_eq!(leftovers.len(), 1, "{listing}");
    let row = &leftovers[0];
    assert_eq!(row["branches"], serde_json::json!(["free"]));
    assert_eq!(row["folder_present"], true);
    assert_eq!(row["undeletable"], serde_json::json!([]));
    assert_eq!(row["left_by"], "manager");
    assert_eq!(row["offers_delete"], true);
    assert_eq!(row["branch_provenance"], serde_json::Value::Null);
    let path = PathBuf::from(row["path"].as_str().unwrap());

    // While the subfolder is still read-only, deleting the leftover folder fails
    // with 500 failed + x-dux-done: folder-partly + leftovers/more data, never 200.
    let (status, headers, still) = delete_leftover_with_headers(f.addr, &path, &["free"]).await;
    assert_eq!(status, 500, "{still}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("failed")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::DONE_HEADER),
        Some("folder-partly")
    );
    assert_eq!(still["error"], "failed", "{still}");
    assert!(still["leftovers"].is_array(), "{still}");
    assert!(still["more"].is_u64(), "{still}");

    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (status, _headers, reply) = delete_leftover_with_headers(f.addr, &path, &["free"]).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["removed"], true, "{reply}");
    assert_eq!(reply["warning"], false, "{reply}");
    assert!(
        reply["message"]
            .as_str()
            .unwrap()
            .starts_with("Deleted the left-over folder at "),
        "{reply}"
    );
    assert!(
        reply["segments"].is_array(),
        "the sentence carries its names"
    );
    assert!(!path.exists());
    assert!(!branch_exists(&repo, "free"));
    let (_, listing) = list(f.addr, "p1").await;
    assert_eq!(listing["leftovers"], serde_json::json!([]));
}

#[tokio::test]
async fn deleting_a_leftover_folder_that_is_already_gone_answers_200() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("SKIPPED: root can empty a directory with no write permission");
        return;
    }
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    let held = f.free.join(".astro");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("lock"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (status, _, _) = delete_with_headers(f.addr, "p1", &f.free, "&delete_branch=true").await;
    assert_eq!(status, 500);

    let (_, listing) = list(f.addr, "p1").await;
    let path = PathBuf::from(listing["leftovers"][0]["path"].as_str().unwrap());

    // Remove the folder by hand before asking dux to delete it.
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&path).unwrap();

    let (status, headers, body) = delete_leftover_with_headers(f.addr, &path, &["free"]).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        None,
        "{body}"
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::DONE_HEADER),
        None,
        "{body}"
    );
    assert_eq!(body["removed"], false, "{body}");
    assert_eq!(body["warning"], false, "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|m| m.contains("was already gone")),
        "{body}"
    );
    assert!(body["segments"].is_array(), "{body}");
    assert!(!branch_exists(&repo, "free"));
    let (_, listing) = list(f.addr, "p1").await;
    assert_eq!(listing["leftovers"], serde_json::json!([]));
}

#[tokio::test]
async fn deleting_an_already_gone_leftover_whose_branch_is_refused_is_422_with_folder_done_and_branch_data()
 {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!("SKIPPED: root can empty a directory with no write permission");
        return;
    }
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    let held = f.free.join(".astro");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("lock"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (status, _, _) = delete_with_headers(f.addr, "p1", &f.free, "&delete_branch=true").await;
    assert_eq!(status, 500);

    let (_, listing) = list(f.addr, "p1").await;
    let path = PathBuf::from(listing["leftovers"][0]["path"].as_str().unwrap());

    // Remove the folder by hand and check out `free` in the repo so git refuses to delete it.
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&path).unwrap();
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/free"]);

    let (status, headers, body) = delete_leftover_with_headers(f.addr, &path, &["free"]).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("refused")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::DONE_HEADER),
        Some("folder")
    );
    assert_eq!(
        header(&headers, dux_core::client::stated::FIELD_HEADER),
        Some("delete_branches")
    );
    assert_eq!(body["error"], "refused", "{body}");
    assert_eq!(body["branch"][0]["name"], "free", "{body}");
    assert_eq!(body["branch"][0]["outcome"], "refused", "{body}");
    assert!(body.get("branches").is_none(), "{body}");
    assert!(branch_exists(&repo, "free"));
}

#[tokio::test]
async fn deleting_a_folder_dux_has_no_record_of_is_refused_in_words() {
    let f = boot().await;
    let (status, headers, reply) = delete_leftover_with_headers(f.addr, &f.free, &["free"]).await;
    assert_eq!(status, 404, "{reply}");
    assert_eq!(
        header(&headers, dux_core::answer::REASON_HEADER),
        Some("unknown")
    );
    assert_eq!(
        header(&headers, dux_core::answer::SUBJECT_HEADER),
        Some("folder")
    );
    assert_eq!(reply["error"], "unknown", "{reply}");
    assert!(reply["segments"].is_array(), "{reply}");
    assert!(f.free.exists());
    assert!(branch_exists(&f.tmp.path().join("repo"), "free"));
}

fn cli_client_for(addr: SocketAddr, tmp: &Path) -> dux_core::client::connect::Client {
    let lock = tmp.join("cli").join("dux.lock");
    let target = dux_core::client::connect::Target::Remote {
        name: "here".to_string(),
        remote: dux_core::client::remotes::Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        },
    };
    dux_core::client::connect::connect(&target, &lock).expect("connect CLI client to test server")
}

#[tokio::test]
async fn cli_reader_handles_real_worktree_delete_route_answers() {
    use dux_core::client::Exit;
    use dux_core::client::workspace::{BranchOnRemoval, perform_worktree_removal, worktrees_rm};

    let f = boot_with_wait(Some(1)).await;
    let repo = f.tmp.path().join("repo");
    let addr = f.addr;
    let tmp_dir = f.tmp.path().to_path_buf();

    // 1. Attached worktree -> real 409 in-the-way -> CLI Exit::Refused (3).
    let (attached_err, held_planned, dirty_planned, free_planned) =
        tokio::task::spawn_blocking(move || {
            let client = cli_client_for(addr, &tmp_dir);
            let held = worktrees_rm(&client, "p1", "held", BranchOnRemoval::Keep).unwrap();
            let attached_err = perform_worktree_removal(&client, &held).unwrap_err();
            let dirty = worktrees_rm(&client, "p1", "dirty", BranchOnRemoval::Delete).unwrap();
            let free = worktrees_rm(&client, "p1", "free", BranchOnRemoval::Delete).unwrap();
            (attached_err, held, dirty, free)
        })
        .await
        .unwrap();
    let _ = held_planned;
    assert_eq!(attached_err.exit, Exit::Refused, "{attached_err}");
    assert!(
        attached_err.message.contains("An agent is working"),
        "{attached_err}"
    );
    assert!(f.held.exists());

    // 2. Worktree held past wait -> real 409 in-the-way -> CLI Exit::Refused (3).
    let hold = f
        .worktree_ops
        .hold(
            &f.dirty,
            dux_core::worktree_ops::WorktreeOpKind::EditorWrite,
        )
        .expect("hold dirty worktree");
    let tmp_dir = f.tmp.path().to_path_buf();
    let (wait_err, dirty_planned) = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        let err = perform_worktree_removal(&client, &dirty_planned).unwrap_err();
        (err, dirty_planned)
    })
    .await
    .unwrap();
    drop(hold);
    assert_eq!(wait_err.exit, Exit::Refused, "{wait_err}");
    assert!(
        wait_err.message.starts_with("The worktree at "),
        "{wait_err}"
    );
    assert!(f.dirty.exists());

    // 3. Branch refused -> real 422 refused + x-dux-done: worktree -> CLI Exit::Failed (1).
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/free"]);
    let tmp_dir = f.tmp.path().to_path_buf();
    let (refused_err, clean_ok) = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        let refused_err = perform_worktree_removal(&client, &free_planned).unwrap_err();
        let clean_ok = perform_worktree_removal(&client, &dirty_planned).unwrap();
        (refused_err, clean_ok)
    })
    .await
    .unwrap();
    assert_eq!(refused_err.exit, Exit::Failed, "{refused_err}");
    assert!(
        refused_err.message.contains("its branch is still there"),
        "{refused_err}"
    );
    assert!(!f.free.exists());
    assert!(branch_exists(&repo, "free"));

    // 4. Clean removal with branch deleted -> real 200 -> CLI Ok (exit 0).
    assert!(clean_ok.contains("Removed the worktree at "), "{clean_ok}");
    assert!(!f.dirty.exists());
    assert!(!branch_exists(&repo, "dirty"));
}

#[tokio::test]
async fn cli_reader_handles_real_leftover_delete_route_answers() {
    use dux_core::client::Exit;
    use dux_core::client::workspace::{LeftoverBranches, leftovers_rm, perform_leftover_removal};
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        eprintln!("SKIPPED: root can empty a directory with no write permission");
        return;
    }
    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    let held = f.free.join(".astro");
    std::fs::create_dir_all(&held).unwrap();
    std::fs::write(held.join("lock"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (status, _, _) = delete_with_headers(f.addr, "p1", &f.free, "&delete_branch=true").await;
    assert_eq!(status, 500);

    let (_, listing) = list(f.addr, "p1").await;
    let path = PathBuf::from(listing["leftovers"][0]["path"].as_str().unwrap());
    let path_str = path.to_string_lossy().into_owned();
    let addr = f.addr;

    // 1. Folder still read-only -> real 500 failed + x-dux-done: folder-partly -> CLI Exit::Failed (1).
    let tmp_dir = f.tmp.path().to_path_buf();
    let (still_err, planned) = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        let planned = leftovers_rm(
            &client,
            "p1",
            &path_str,
            &LeftoverBranches::Named(vec!["free".to_string()]),
        )
        .unwrap();
        let err = perform_leftover_removal(&client, &planned).unwrap_err();
        (err, planned)
    })
    .await
    .unwrap();
    assert_eq!(still_err.exit, Exit::Failed, "{still_err}");
    assert!(
        still_err.message.contains("Could not delete everything"),
        "{still_err}"
    );

    // 2. Folder removed by hand while branch is checked out -> real 422 refused -> CLI Exit::Failed (1).
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&path).unwrap();
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/free"]);
    let tmp_dir = f.tmp.path().to_path_buf();
    let (refused_err, planned) = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        let err = perform_leftover_removal(&client, &planned).unwrap_err();
        (err, planned)
    })
    .await
    .unwrap();
    assert_eq!(refused_err.exit, Exit::Failed, "{refused_err}");
    assert!(
        refused_err.message.contains("was already gone")
            && refused_err.message.contains("refused to delete branch"),
        "{refused_err}"
    );
    assert!(branch_exists(&repo, "free"));

    // 3. Branch now free on already-gone folder -> real 200 -> CLI Ok (exit 0).
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let tmp_dir = f.tmp.path().to_path_buf();
    let ok_msg = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        perform_leftover_removal(&client, &planned).unwrap()
    })
    .await
    .unwrap();
    assert!(
        ok_msg.contains("was already gone") && ok_msg.contains("Deleted its branch free."),
        "{ok_msg}"
    );
    assert!(!branch_exists(&repo, "free"));
}

fn seed_occupied_worktree_and_leftover(
    root: &Path,
) -> (PathBuf, PathBuf, dux_core::config::DuxPaths) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);

    let managed = root.join("worktrees").join("repo");
    std::fs::create_dir_all(&managed).expect("create managed dir");
    let wt = managed.join("busy-wt");
    dux_core::test_git::add_dux_worktree(
        &repo,
        "busy-wt",
        &wt,
        &paths_in(root).sessions_db_path,
        "p1",
    );
    let wt_sub = wt.join("sub");
    std::fs::create_dir_all(&wt_sub).expect("create worktree subdir");
    let leftover = managed.join("leftover-dir");
    std::fs::create_dir_all(&leftover).expect("create leftover dir");

    let paths = paths_in(root);
    let store = SessionStore::open(&paths.sessions_db_path).expect("open session store");
    store
        .upsert_project(&ProjectConfig {
            id: "p1".to_string(),
            path: repo.to_string_lossy().into_owned(),
            name: Some("repo".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .expect("upsert project");
    let n = chrono::Utc::now();
    let standalone = |id: &str, title: &str, dir: &Path| dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: Some(title.to_string()),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: n,
        updated_at: n,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Folder(
            dux_core::model::FolderWorkspace::chosen(dir.to_string_lossy().into_owned()),
        ),
    };
    store
        .create_session(&standalone("s-wt", "solo-wt", &wt_sub))
        .expect("seed worktree occupant");
    store
        .create_session(&standalone("s-lo", "solo-lo", &leftover))
        .expect("seed leftover occupant");
    store
        .record_leftover_folder(&dux_core::leftover_folders::LeftoverFolderRecord {
            path: leftover.to_string_lossy().into_owned(),
            project_id: "p1".to_string(),
            branches: Vec::new(),
            provenance: None,
            identity: dux_core::leftover_folders::FolderIdentity {
                dev: 1,
                ino: 1,
                birth_ns: None,
            },
        })
        .expect("record leftover folder");
    (wt, leftover, paths)
}

#[tokio::test]
async fn occupied_worktree_and_leftover_deletes_return_occupant_and_folder_chips() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let (wt, leftover, paths) = seed_occupied_worktree_and_leftover(tmp.path());
    let mut engine = bootstrap_engine(&paths).unwrap();
    dux_core::test_provider::defuse_config(&mut engine.config);
    let handle = spawn_test_engine(engine, &tmp);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    // 1. Worktree manager DELETE on occupied worktree.
    let (status, headers, body) = delete_with_headers(addr, "p1", &wt, "").await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        header(&headers, "x-dux-reason"),
        Some("in-the-way"),
        "{body}"
    );
    let wt_json = reply(&body);
    let wt_segments = wt_json["segments"]
        .as_array()
        .unwrap_or_else(|| panic!("expected segments in {wt_json}"));
    let wt_short = dux_core::home_path::shorten_home(&wt);
    assert!(
        wt_segments.contains(&serde_json::json!({ "name": wt_short, "quoted": false })),
        "worktree folder must be a chip: {wt_segments:?}"
    );
    assert!(
        wt_segments.contains(&serde_json::json!({ "name": "solo-wt", "quoted": true })),
        "occupant name must be a chip: {wt_segments:?}"
    );
    let wt_msg = wt_json["message"].as_str().expect("message");
    assert!(
        !wt_msg.contains("Try again once it has stopped"),
        "agent occupant must not append stop instruction: {wt_msg}"
    );

    // 2. Leftover folder POST delete on occupied folder.
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/projects/p1/leftover-folders/delete"
        ))
        .json(&serde_json::json!({
            "path": leftover.to_string_lossy(),
            "delete_branches": []
        }))
        .send()
        .await
        .unwrap();
    let lo_status = resp.status().as_u16();
    let lo_headers = resp.headers().clone();
    let lo_body = resp.text().await.unwrap();
    assert_eq!(lo_status, 409, "{lo_body}");
    assert_eq!(
        header(&lo_headers, "x-dux-reason"),
        Some("in-the-way"),
        "{lo_body}"
    );
    let lo_json = reply(&lo_body);
    let lo_segments = lo_json["segments"]
        .as_array()
        .unwrap_or_else(|| panic!("expected segments in {lo_json}"));
    let lo_short = dux_core::home_path::shorten_home(&leftover);
    assert!(
        lo_segments.contains(&serde_json::json!({ "name": lo_short, "quoted": false })),
        "leftover folder must be a chip: {lo_segments:?}"
    );
    assert!(
        lo_segments.contains(&serde_json::json!({ "name": "solo-lo", "quoted": true })),
        "occupant name must be a chip: {lo_segments:?}"
    );
    let lo_msg = lo_json["message"].as_str().expect("message");
    assert_eq!(lo_msg.matches(&lo_short).count(), 1, "{lo_msg}");
    assert!(
        !lo_msg.contains("Try again once it has stopped"),
        "standalone agent occupant must not append stop instruction: {lo_msg}"
    );
}

/// The command line reads the listing the server really builds: a worktree of dux's whose
/// folder is gone is asked about as only unregistered, its branch kept, a request to delete
/// its branch is refused before anything is sent, and the removal leaves the branch.
#[tokio::test]
async fn cli_reads_a_worktree_whose_folder_is_gone_from_the_real_listing() {
    use dux_core::client::Exit;
    use dux_core::client::workspace::{BranchOnRemoval, perform_worktree_removal, worktrees_rm};

    let f = boot().await;
    let repo = f.tmp.path().join("repo");
    std::fs::remove_dir_all(&f.free).expect("delete the folder by hand");
    let (addr, tmp_dir) = (f.addr, f.tmp.path().to_path_buf());

    let (with_branch, kept, removed) = tokio::task::spawn_blocking(move || {
        let client = cli_client_for(addr, &tmp_dir);
        let with_branch = worktrees_rm(&client, "p1", "free", BranchOnRemoval::Delete).unwrap_err();
        let kept = worktrees_rm(&client, "p1", "free", BranchOnRemoval::IfDuxCreatedIt).unwrap();
        let removed = perform_worktree_removal(&client, &kept);
        (with_branch, kept, removed)
    })
    .await
    .unwrap();

    assert_eq!(with_branch.exit, Exit::Usage, "{with_branch}");
    assert!(
        kept.question
            .contains("Removing the worktree only unregisters it from git"),
        "{}",
        kept.question
    );
    assert!(removed.is_ok(), "{removed:?}");
    assert!(branch_exists(&repo, "free"));
}
