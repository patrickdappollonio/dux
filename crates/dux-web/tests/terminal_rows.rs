//! A project or standalone terminal is one tab of a terminal row, as a client
//! of the HTTP API sees it: the row grows by a tab at
//! `/api/v1/terminal-rows/:row/terminals`, puts its tabs in a new order at
//! `/api/v1/terminal-rows/:row/reorder`, loses one tab at that terminal's own
//! address and closes whole at `/api/v1/terminal-rows/:row`. The row's id and
//! its place in the list stay the same whichever tabs close, the first
//! included, and it stops at `[ui] agent_tabs_max` tabs. A closed terminal
//! whose shell has not exited yet is listed as closing, and a close of it is
//! found again: with `force_stop=true` it stops the shell at once.

use std::net::SocketAddr;

use dux_core::config::ProjectConfig;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::spawn_test_engine;
use reqwest::Method;
use serde_json::{Value, json};
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

/// A shell that ignores the signals a close sends, so its close waits out the
/// shutdown wait; it prints once it ignores them.
const STUBBORN: &str = "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done";

/// A server with project `p1`, agent `s1` and a limit of three tabs a row.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_running("cat", &[]).await
}

/// [`boot`], its terminals running `command` with `args`, and a shutdown wait
/// longer than any test.
async fn boot_running(
    command: &str,
    args: &[&str],
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let repo = root.join("repo");
    let worktree = root.join("wt1");
    std::fs::create_dir_all(&repo).expect("create the project folder");
    std::fs::create_dir_all(&worktree).expect("create the agent's folder");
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
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: None,
                started_providers: Vec::new(),
                desired_running: true,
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
                        branch_name: "feat".to_string(),
                        initial_branch: "feat".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: worktree.to_string_lossy().into_owned(),
                    },
                ),
            })
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.terminal.command = command.to_string();
    engine.config.terminal.args = args.iter().map(ToString::to_string).collect();
    engine.config.ui.agent_tabs_max = 3;
    engine.config.shutdown_timeout_seconds = 300;
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

/// Send `method path` with `body`, answering the status, the `Location` header
/// and the body text.
async fn send(
    addr: SocketAddr,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Option<String>, String) {
    let mut request = reqwest::Client::new().request(method, format!("http://{addr}{path}"));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("send the request");
    let status = response.status().as_u16();
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    (status, location, response.text().await.unwrap_or_default())
}

/// Send a reorder, answering its status, reason and subject headers, and body.
async fn reorder_answer(
    addr: SocketAddr,
    path: &str,
    body: Value,
) -> (u16, Option<String>, Option<String>, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .json(&body)
        .send()
        .await
        .expect("send the reorder");
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let reason = header(dux_core::answer::REASON_HEADER);
    let subject = header(dux_core::answer::SUBJECT_HEADER);
    (
        status,
        reason,
        subject,
        response.text().await.unwrap_or_default(),
    )
}

/// A terminal create or a tab add that must succeed: its answer as JSON, and
/// its `Location`.
async fn created(addr: SocketAddr, path: &str) -> (Value, String) {
    let (status, location, body) = send(addr, Method::POST, path, None).await;
    assert_eq!(status, 201, "{path}: {body}");
    (
        serde_json::from_str(&body).expect("a created terminal"),
        location.expect("a Location"),
    )
}

/// Every terminal the server lists, as the command line and a fresh page read
/// them.
async fn terminals(addr: SocketAddr) -> Vec<Value> {
    reqwest::get(format!("http://{addr}/api/v1/terminals"))
        .await
        .expect("GET terminals")
        .json()
        .await
        .expect("a JSON listing")
}

/// What the listing says about terminal `id`: its row, its place among the
/// row's tabs, how many tabs the row has, the row's list anchor and its drag
/// position.
async fn place(addr: SocketAddr, id: &str) -> (String, u64, u64, Value, u64) {
    let listed = terminals(addr).await;
    let terminal = listed
        .iter()
        .find(|terminal| terminal["id"] == id)
        .unwrap_or_else(|| panic!("{id} is not listed: {listed:?}"));
    (
        terminal["row"]["id"]
            .as_str()
            .expect("a row id")
            .to_string(),
        terminal["row"]["tab_index"].as_u64().expect("a tab index"),
        terminal["row"]["tab_count"].as_u64().expect("a tab count"),
        terminal["list_after"].clone(),
        terminal["sort_order"].as_u64().expect("a sort order"),
    )
}

/// The operation record at `location` once it has an outcome.
async fn outcome(addr: SocketAddr, location: &str) -> Value {
    for _ in 0..15 {
        let record: Value = reqwest::get(format!("http://{addr}{location}?wait_seconds=2"))
            .await
            .expect("read the record")
            .json()
            .await
            .expect("a record");
        if record["state"] != "running" {
            return record;
        }
    }
    panic!("the operation at {location} never finished");
}

/// The workspace document once `settled` holds of it.
async fn workspace_where(addr: SocketAddr, settled: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let workspace: Value = reqwest::get(format!("http://{addr}/api/v1/workspace"))
            .await
            .expect("GET workspace")
            .json()
            .await
            .expect("a workspace document");
        if settled(&workspace) {
            return workspace;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the workspace never settled: {workspace}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The ids in the workspace's collection `name`.
fn ids_in(workspace: &Value, name: &str) -> Vec<String> {
    workspace[name].as_array().map_or_else(Vec::new, |listed| {
        listed
            .iter()
            .map(|item| item["id"].as_str().expect("an id").to_string())
            .collect()
    })
}

/// Wait until terminal `id` has printed, which a stubborn shell does once it
/// ignores the signals a close sends.
async fn wait_until_printed(addr: SocketAddr, id: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !terminals(addr)
        .await
        .iter()
        .any(|terminal| terminal["id"] == id && terminal["has_output"] == true)
    {
        assert!(tokio::time::Instant::now() < deadline, "{id} never printed");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn id_of(created: &Value) -> String {
    created["terminal_id"]
        .as_str()
        .expect("a terminal id")
        .to_string()
}

#[tokio::test]
async fn a_terminal_row_grows_reorders_and_keeps_its_identity_as_tabs_close() {
    let (addr, _tmp) = boot().await;
    let (first, _) = created(addr, "/api/v1/projects/p1/terminals").await;
    let row = first["row_id"].as_str().expect("a row id").to_string();
    let first = id_of(&first);
    let (status, _, body) = send(
        addr,
        Method::POST,
        "/api/v1/terminals/place",
        Some(json!({ "terminal_id": first, "after_agent": null })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (_, _, _, anchor, sort_order) = place(addr, &first).await;
    assert_eq!(anchor, Value::Null, "the row was moved to the top");

    let mut tabs = vec![first.clone()];
    for _ in 0..2 {
        let (tab, location) =
            created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
        assert_eq!(tab["row_id"], row.as_str());
        let id = id_of(&tab);
        assert_eq!(location, format!("/api/v1/projects/p1/terminals/{id}"));
        tabs.push(id);
    }
    for (index, tab) in (0u64..).zip(&tabs) {
        assert_eq!(
            place(addr, tab).await,
            (row.clone(), index, 3, Value::Null, sort_order),
            "every tab carries the row and the row's place"
        );
    }

    let (status, _, body) = send(
        addr,
        Method::POST,
        &format!("/api/v1/terminal-rows/{row}/terminals"),
        None,
    )
    .await;
    assert_eq!(status, 422, "a fourth tab is over the limit: {body}");
    assert!(body.contains("maximum of 3 tabs"), "{body}");
    assert!(body.contains("agent_tabs_max"), "{body}");

    let reordered = vec![tabs[2].clone(), tabs[0].clone(), tabs[1].clone()];
    let (status, _, body) = send(
        addr,
        Method::POST,
        &format!("/api/v1/terminal-rows/{row}/reorder"),
        Some(json!({ "terminal_ids": reordered })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(place(addr, &tabs[2]).await.1, 0, "the new first tab");
    assert_eq!(place(addr, &tabs[1]).await.1, 2);

    for closed in [&tabs[2], &tabs[0]] {
        let (status, _, body) = send(
            addr,
            Method::DELETE,
            &format!("/api/v1/projects/p1/terminals/{closed}"),
            None,
        )
        .await;
        assert_eq!(status, 202, "the record runs until the shell exits: {body}");
    }
    assert_eq!(
        place(addr, &tabs[1]).await,
        (row.clone(), 0, 1, Value::Null, sort_order),
        "the tab left is the same row, in the same place, with the first tab gone"
    );

    // Room again: the row takes a tab where a new row of its kind opens.
    let (tab, _) = created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
    assert_eq!(place(addr, &id_of(&tab)).await.0, row);
}

#[tokio::test]
async fn closing_a_terminal_row_closes_every_tab_of_it_and_no_other_row() {
    let (addr, _tmp) = boot().await;
    let (first, _) = created(addr, "/api/v1/terminals").await;
    let row = first["row_id"].as_str().expect("a row id").to_string();
    let (second, location) = created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
    assert_eq!(
        location,
        format!("/api/v1/terminals/{}", id_of(&second)),
        "a standalone row's tab answers at the standalone address"
    );
    let (other, _) = created(addr, "/api/v1/terminals").await;
    assert_ne!(other["row_id"], row.as_str(), "a new terminal is a new row");
    let (own, _) = created(addr, "/api/v1/sessions/s1/terminals").await;
    assert!(
        own.get("row_id").is_none(),
        "an agent's terminal is in no row"
    );

    let (status, location, body) = send(
        addr,
        Method::DELETE,
        &format!("/api/v1/terminal-rows/{row}"),
        None,
    )
    .await;
    assert_eq!(status, 202, "the record runs until the shells exit: {body}");
    let record = outcome(addr, &location.expect("the record's address")).await;
    assert_eq!(record["state"], "succeeded", "{record}");

    let listed: Vec<String> = terminals(addr)
        .await
        .iter()
        .map(|terminal| terminal["id"].as_str().expect("an id").to_string())
        .collect();
    assert!(!listed.contains(&id_of(&first)), "{listed:?}");
    assert!(!listed.contains(&id_of(&second)), "{listed:?}");
    assert!(listed.contains(&id_of(&other)), "{listed:?}");
    assert!(listed.contains(&id_of(&own)), "{listed:?}");

    let (status, _, body) = send(
        addr,
        Method::POST,
        &format!("/api/v1/terminal-rows/{row}/terminals"),
        None,
    )
    .await;
    assert_eq!(status, 404, "a closed row takes no tab: {body}");
    let (status, _, body) = send(
        addr,
        Method::POST,
        &format!("/api/v1/terminal-rows/{row}/reorder"),
        Some(json!({ "terminal_ids": [id_of(&first), id_of(&second)] })),
    )
    .await;
    assert_eq!(status, 404, "a closed row has no tabs to reorder: {body}");
    let (status, _, body) = send(
        addr,
        Method::DELETE,
        &format!("/api/v1/terminal-rows/{row}"),
        None,
    )
    .await;
    assert_eq!(status, 404, "a closed row cannot close again: {body}");
}

/// A reorder that repeats an id or names none is malformed on both terminal
/// lists, and one that names a list that moved is changed.
#[tokio::test]
async fn terminal_reorders_tell_a_malformed_order_from_a_changed_list() {
    let (addr, _tmp) = boot().await;
    let (first, _) = created(addr, "/api/v1/projects/p1/terminals").await;
    let row = first["row_id"].as_str().expect("a row id").to_string();
    let first = id_of(&first);
    let (second, _) = created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
    let second = id_of(&second);

    let row_path = format!("/api/v1/terminal-rows/{row}/reorder");
    for (ids, said) in [
        (vec![first.clone(), first.clone()], "duplicate ids"),
        (Vec::new(), "got 0"),
    ] {
        let (status, reason, subject, body) =
            reorder_answer(addr, &row_path, json!({ "terminal_ids": ids })).await;
        assert_eq!(status, 400, "{ids:?}: {body}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{ids:?}: {body}");
        assert_eq!(subject, None, "{ids:?}: {body}");
        let answer: Value = serde_json::from_str(&body).expect("an answer");
        assert_eq!(answer["error"], "invalid", "{ids:?}: {answer}");
        let message = answer["message"].as_str().expect("a sentence");
        assert!(message.contains(said), "{ids:?}: {message}");
    }
    let (status, reason, subject, body) =
        reorder_answer(addr, &row_path, json!({ "terminal_ids": [first] })).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(reason.as_deref(), Some("changed"), "{body}");
    assert_eq!(subject.as_deref(), Some("list"), "{body}");
    let answer: Value = serde_json::from_str(&body).expect("an answer");
    assert_eq!(answer["error"], "changed", "{answer}");
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|message| message.contains("changed while you were moving")),
        "{answer}"
    );

    let list_path = "/api/v1/terminals/reorder";
    for (ids, said) in [
        (vec![second.clone(), second.clone()], "duplicate ids"),
        (Vec::new(), "got 0"),
    ] {
        let (status, reason, subject, body) =
            reorder_answer(addr, list_path, json!({ "terminal_ids": ids })).await;
        assert_eq!(status, 400, "{ids:?}: {body}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{ids:?}: {body}");
        assert_eq!(subject, None, "{ids:?}: {body}");
        let answer: Value = serde_json::from_str(&body).expect("an answer");
        assert_eq!(answer["error"], "invalid", "{ids:?}: {answer}");
        let message = answer["message"].as_str().expect("a sentence");
        assert!(message.contains(said), "{ids:?}: {message}");
    }
    for stale in [vec![second], vec![String::new()]] {
        let (status, reason, subject, body) =
            reorder_answer(addr, list_path, json!({ "terminal_ids": stale })).await;
        assert_eq!(status, 409, "{stale:?}: {body}");
        assert_eq!(reason.as_deref(), Some("changed"), "{stale:?}: {body}");
        assert_eq!(subject.as_deref(), Some("list"), "{stale:?}: {body}");
        let answer: Value = serde_json::from_str(&body).expect("an answer");
        assert_eq!(answer["error"], "changed", "{stale:?}: {answer}");
        assert!(
            answer["message"]
                .as_str()
                .is_some_and(|message| message.contains("changed while you were moving")),
            "{stale:?}: {answer}"
        );
    }
}

/// The answer to a row reorder names the first workspace revision sure to
/// show the new order, as an agent's tab reorder does, so a page can stop
/// holding its own order there and show whatever came after it.
#[tokio::test]
async fn a_row_reorder_names_the_first_workspace_revision_that_shows_it() {
    let (addr, _tmp) = boot().await;
    let (first, _) = created(addr, "/api/v1/projects/p1/terminals").await;
    let row = first["row_id"].as_str().expect("a row id").to_string();
    let first = id_of(&first);
    let (second, _) = created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
    let second = id_of(&second);

    let (status, _, body) = send(
        addr,
        Method::POST,
        &format!("/api/v1/terminal-rows/{row}/reorder"),
        Some(json!({ "terminal_ids": [second, first] })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let answer: Value = serde_json::from_str(&body).expect("a JSON answer");
    let min_rev = answer["min_workspace_rev"]
        .as_u64()
        .unwrap_or_else(|| panic!("the answer names a revision: {body}"));

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let workspace = loop {
        let workspace: Value = reqwest::get(format!("http://{addr}/api/v1/workspace"))
            .await
            .expect("GET workspace")
            .json()
            .await
            .expect("a JSON document");
        let rev = workspace["rev"]
            .as_u64()
            .expect("the document carries a rev");
        if rev >= min_rev {
            break workspace;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the workspace never reached revision {min_rev}; it is at {rev}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let tab_index = |id: &str| {
        workspace["terminals"]
            .as_array()
            .expect("the document lists its terminals")
            .iter()
            .find(|terminal| terminal["id"] == id)
            .and_then(|terminal| terminal["row"]["tab_index"].as_u64())
            .unwrap_or_else(|| panic!("{id} has no place in a row: {workspace}"))
    };
    assert_eq!(
        (tab_index(&second), tab_index(&first)),
        (0, 1),
        "a document at or past the named revision shows the new order"
    );
}

/// A terminal whose shell ignores the close stays listed as closing, and only
/// there; closing it again finds it at its own address, says it is already
/// closing, and with `force_stop=true` stops the shell at once, which ends both
/// records with the final's sentence.
#[tokio::test]
async fn a_closing_terminal_is_found_again_and_force_stopped_only_when_asked() {
    let (addr, _tmp) = boot_running("sh", &["-c", STUBBORN]).await;
    let (created_terminal, _) = created(addr, "/api/v1/terminals").await;
    let id = id_of(&created_terminal);
    let row = created_terminal["row_id"]
        .as_str()
        .expect("a row")
        .to_string();
    wait_until_printed(addr, &id).await;
    let address = format!("/api/v1/terminals/{id}");

    let (status, location, body) = send(addr, Method::DELETE, &address, None).await;
    assert_eq!(status, 202, "{body}");
    let first_close = location.expect("the record's address");
    assert!(
        !terminals(addr).await.iter().any(|t| t["id"] == id.as_str()),
        "a closing terminal is not a live one"
    );
    let workspace = workspace_where(addr, |w| {
        ids_in(w, "closing_terminals") == std::slice::from_ref(&id)
    })
    .await;
    assert!(
        !ids_in(&workspace, "terminals").contains(&id),
        "{workspace}"
    );
    assert_eq!(workspace["closing_terminals"][0]["row"]["id"], row.as_str());
    let closing: Value = reqwest::get(format!("http://{addr}/api/v1/closing-terminals"))
        .await
        .expect("GET closing terminals")
        .json()
        .await
        .expect("a JSON listing");
    assert_eq!(
        closing, workspace["closing_terminals"],
        "the thin read lists it too"
    );

    let (status, location, body) = send(
        addr,
        Method::DELETE,
        &format!("{address}?operation=1"),
        None,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let again = outcome(addr, &location.expect("the record's address")).await;
    assert!(
        again["message"]
            .as_str()
            .is_some_and(|m| m.contains("is already closing")),
        "{again}"
    );
    let (status, _, body) = send(
        addr,
        Method::DELETE,
        &format!("/api/v1/projects/p1/terminals/{id}?force_stop=true"),
        None,
    )
    .await;
    assert_eq!(
        status, 404,
        "a standalone terminal is not the project's: {body}"
    );
    assert_eq!(
        ids_in(&workspace_where(addr, |_| true).await, "closing_terminals"),
        std::slice::from_ref(&id),
        "a close without force_stop leaves it closing"
    );

    let (status, location, body) = send(
        addr,
        Method::DELETE,
        &format!("{address}?force_stop=true&operation=1"),
        None,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let forced = outcome(addr, &location.expect("the record's address")).await;
    let said = forced["message"].as_str().expect("a sentence").to_string();
    let label = created_terminal["label"].as_str().expect("a label");
    assert_eq!(
        said,
        format!("Force-stopped {label}. Anything that was running in it is gone."),
        "{forced}"
    );
    assert_eq!(outcome(addr, &first_close).await["message"], said.as_str());
    workspace_where(addr, |w| ids_in(w, "closing_terminals").is_empty()).await;
    let (status, _, body) = send(addr, Method::DELETE, &address, None).await;
    assert_eq!(status, 404, "a stopped terminal is gone: {body}");
}

/// A row whose every tab is closing is still found at its address: closing it
/// again says it is already closing, and with `force_stop=true` stops them all.
#[tokio::test]
async fn a_closing_terminal_row_is_force_stopped_only_when_asked() {
    let (addr, _tmp) = boot_running("sh", &["-c", STUBBORN]).await;
    let (first, _) = created(addr, "/api/v1/projects/p1/terminals").await;
    let row = first["row_id"].as_str().expect("a row").to_string();
    let (second, _) = created(addr, &format!("/api/v1/terminal-rows/{row}/terminals")).await;
    for tab in [id_of(&first), id_of(&second)] {
        wait_until_printed(addr, &tab).await;
    }
    let address = format!("/api/v1/terminal-rows/{row}");

    let (status, _, body) = send(addr, Method::DELETE, &address, None).await;
    assert_eq!(status, 202, "{body}");
    workspace_where(addr, |w| ids_in(w, "closing_terminals").len() == 2).await;

    let (status, location, body) = send(
        addr,
        Method::DELETE,
        &format!("{address}?operation=1"),
        None,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let again = outcome(addr, &location.expect("the record's address")).await;
    assert!(
        again["message"]
            .as_str()
            .is_some_and(|m| m.contains("is already closing")),
        "{again}"
    );

    let (status, _, body) = send(
        addr,
        Method::DELETE,
        &format!("{address}?force_stop=true"),
        None,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    workspace_where(addr, |w| ids_in(w, "closing_terminals").is_empty()).await;
    let (status, _, body) = send(addr, Method::DELETE, &address, None).await;
    assert_eq!(status, 404, "the row ends with its last tab: {body}");
}

/// An agent's closing terminal is nested under the agent in the agents read,
/// apart from its open ones, and is force-stopped at the agent's address.
#[tokio::test]
async fn an_agents_closing_terminal_is_listed_under_the_agent_and_found_at_its_address() {
    let (addr, _tmp) = boot_running("sh", &["-c", STUBBORN]).await;
    let (own, _) = created(addr, "/api/v1/sessions/s1/terminals").await;
    let id = id_of(&own);
    wait_until_printed(addr, &id).await;
    let address = format!("/api/v1/sessions/s1/terminals/{id}");

    let (status, _, body) = send(addr, Method::DELETE, &address, None).await;
    assert_eq!(status, 202, "{body}");
    let agents: Value = reqwest::get(format!("http://{addr}/api/v1/sessions"))
        .await
        .expect("GET sessions")
        .json()
        .await
        .expect("a JSON listing");
    assert_eq!(agents[0]["terminals"], json!([]), "{agents}");
    assert_eq!(
        ids_in(&agents[0], "closing_terminals"),
        std::slice::from_ref(&id),
        "{agents}"
    );
    let agent: Value = reqwest::get(format!("http://{addr}/api/v1/sessions/s1"))
        .await
        .expect("GET the agent")
        .json()
        .await
        .expect("a JSON agent");
    assert_eq!(
        ids_in(&agent, "closing_terminals"),
        std::slice::from_ref(&id),
        "the one agent's read lists it as the list read does: {agent}"
    );

    let (status, _, body) = send(
        addr,
        Method::DELETE,
        &format!("{address}?force_stop=true"),
        None,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    workspace_where(addr, |w| ids_in(w, "closing_terminals").is_empty()).await;
}
