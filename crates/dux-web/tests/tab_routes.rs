//! End-to-end tests for the agent-tab routes under
//! `/api/v1/sessions/:id/tabs`: creating, closing and retargeting a tab,
//! provider validation, the slot tab's promotion when it is closed and the
//! refusal to close a session's only tab, the focused-tab memory, tab ownership
//! (a tab addressed under another session is a 404), and the nested per-tab PTY
//! socket's ownership check and per-agent connection cap. A tab whose launch
//! fails asynchronously is covered here too, along with the explicit start that
//! retries it.

use std::net::SocketAddr;

use axum::Router;
use dux_core::config::{ProjectConfig, ProviderCommandConfig};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::{AppState, RouterParams, build_app};
use engine_tick::spawn_test_engine;

#[path = "support/sample_session.rs"]
mod sample_session;
use sample_session::sample_session;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

/// Boot a server (auth OFF) with two sessions (`s1`, `s2`) in project `p1`. The
/// provider `claude` is overridden to `cat` (a runnable program that holds its
/// stdin open) so a created tab's async launch succeeds and its row persists for
/// the assertions that follow.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with_tab_per_agent(dux_core::config::DEFAULT_MAX_WEBSOCKET_TABS_PER_AGENT).await
}

async fn boot_with_tab_per_agent(
    tab_per_agent: u32,
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_tuned(tab_per_agent, |params| params).await
}

async fn boot_tuned(
    tab_per_agent: u32,
    tune: impl FnOnce(RouterParams) -> RouterParams,
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_full(tab_per_agent, None, tune).await
}

/// [`boot_tuned`], with the web password set to `password` when one is given.
async fn boot_full(
    tab_per_agent: u32,
    password: Option<&str>,
    tune: impl FnOnce(RouterParams) -> RouterParams,
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let wt1 = root.join("wt1");
    let wt2 = root.join("wt2");
    std::fs::create_dir_all(&wt1).expect("create the test directory");
    std::fs::create_dir_all(&wt2).expect("create the test directory");

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .create_session(&sample_session("s1", wt1.to_string_lossy().as_ref()))
            .expect("save the test agent");
        store
            .create_session(&sample_session("s2", wt2.to_string_lossy().as_ref()))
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
    if let Some(password) = password {
        engine.config.server.auth.password_hash =
            dux_core::auth::hash_password(&dux_core::auth::Password::new(password.to_string()))
                .expect("hash the test password");
    }
    let handle = spawn_test_engine(engine, &tmp);
    let params = RouterParams::plain_http().with_max_websocket_connections(
        dux_core::config::DEFAULT_MAX_WEBSOCKET_EVENTS_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_AGENT_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_TERMINAL_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_TAB_CONNECTIONS,
        tab_per_agent,
    );
    let app = build_app(handle, Router::<AppState>::new(), tune(params));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a loopback port");
    let addr = listener.local_addr().expect("read the bound address");
    // Served the way every serve leg is, with both ends of each connection
    // recorded for the auth layer.
    tokio::spawn(async move {
        axum::serve(
            dux_web::auth::provenance::Recorded(listener),
            app.into_make_service_with_connect_info::<dux_web::auth::Arrival>(),
        )
        .await
        .expect("serve the test router");
    });
    (addr, tmp)
}

/// Like `boot()`, but also configures a `"broken"` provider whose command is a
/// nonexistent binary, so a tab created against it fails its async launch
/// instead of coming up live.
async fn boot_with_broken_provider() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with_broken_provider_and_claude("cat").await
}

/// `boot_with_broken_provider`, with the command `claude` (the sessions' own
/// provider, so the SLOT tab's) chosen by the caller: pass a nonexistent binary
/// to make the slot tab's launch fail the way a broken resume does.
async fn boot_with_broken_provider_and_claude(
    claude_command: &str,
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with_claude(ProviderCommandConfig {
        command: claude_command.to_string(),
        args: vec![],
        resume_args: None,
        ..Default::default()
    })
    .await
}

/// `boot_with_broken_provider_and_claude`, with the whole `claude` block chosen by
/// the caller and a shutdown wait longer than any test.
async fn boot_with_claude(
    claude: ProviderCommandConfig,
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let wt1 = root.join("wt1");
    std::fs::create_dir_all(&wt1).expect("create the test directory");

    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("save the test project");
        store
            .create_session(&sample_session("s1", wt1.to_string_lossy().as_ref()))
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine
        .config
        .providers
        .commands
        .insert("claude".to_string(), claude);
    engine.config.shutdown_timeout_seconds = 300;
    engine.config.providers.commands.insert(
        "broken".to_string(),
        ProviderCommandConfig {
            command: "/nonexistent/dux-test-broken-provider-binary".to_string(),
            args: vec![],
            resume_args: None,
            ..Default::default()
        },
    );
    let handle = spawn_test_engine(engine, &tmp);
    let params = RouterParams::plain_http().with_max_websocket_connections(
        dux_core::config::DEFAULT_MAX_WEBSOCKET_EVENTS_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_AGENT_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_TERMINAL_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_TAB_CONNECTIONS,
        dux_core::config::DEFAULT_MAX_WEBSOCKET_TABS_PER_AGENT,
    );
    let app = build_app(handle, Router::<AppState>::new(), params);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

/// The creation is followed to its outcome so the tab's launch has reported and
/// nothing still holds the tab when the caller acts on it.
async fn create_extra_tab(client: &reqwest::Client, addr: SocketAddr, session: &str) -> String {
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/{session}/tabs?operation=1"
        ))
        .send()
        .await
        .expect("send the request");
    let record = followed_outcome(client, addr, resp).await;
    assert_eq!(
        record["state"], "succeeded",
        "the tab should come up: {record}"
    );
    record["created"][0]
        .as_str()
        .unwrap_or_else(|| panic!("the record names the tab: {record}"))
        .to_string()
}

#[tokio::test]
async fn post_tabs_creates_and_returns_an_attachable_id() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs"))
        .json(&serde_json::json!({ "provider": "claude" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let location = resp.headers()["location"].to_str().unwrap().to_string();
    let start = resp
        .headers()
        .get("x-dux-operation")
        .map(|value| value.to_str().unwrap().to_string())
        .expect("the record of the start that continues");
    let body: serde_json::Value = resp.json().await.unwrap();
    let tab_id = body["tab_id"].as_str().unwrap();
    assert_ne!(tab_id, "");
    assert_eq!(body["provider"], "claude");
    assert_eq!(location, format!("/api/v1/sessions/s1/tabs/{tab_id}"));
    let record: serde_json::Value = client
        .get(format!(
            "http://{addr}/api/v1/operations/{start}?wait_seconds=20"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(record["kind"], "tab.create", "{record}");
    assert_eq!(record["created"][0], tab_id, "{record}");
    assert_eq!(record["state"], "succeeded", "{record}");

    // Followed as an operation, the create ends when the tab's launch reports,
    // on the launch's own sentence, and names the tab.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs?operation=1"))
        .json(&serde_json::json!({ "provider": "claude" }))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "tab.create");
    assert_eq!(record["state"], "succeeded");
    assert_eq!(record["message"], "Started a fresh claude tab.");
    let tab = record["created"][0].as_str().expect("the created tab");
    let session = wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, tab)).await;
    assert!(tab_has_live_process(&session, tab), "{session}");
}

/// A create whose body or query cannot be read is a malformed request,
/// answered with its reason; one with no body at all still creates.
#[tokio::test]
async fn post_tabs_answers_a_malformed_request_as_invalid() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    for (uri, body) in [
        ("/api/v1/sessions/s1/tabs", r#"{"provider": "#),
        ("/api/v1/sessions/s1/tabs", r#"{"provider": 7}"#),
        ("/api/v1/sessions/s1/tabs?operation=often", "{}"),
    ] {
        let resp = client
            .post(format!("http://{addr}{uri}"))
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "{uri} {body}");
        assert_eq!(resp.headers()["x-dux-reason"], "invalid", "{uri} {body}");
    }
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
}

#[tokio::test]
async fn post_tabs_rejects_an_unconfigured_provider() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs"))
        .json(&serde_json::json!({ "provider": "bogus-provider" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(resp.headers()["x-dux-reason"], "refused");
}

/// Poll `/api/v1/sessions/:id` until `pred` matches the decoded body, or give
/// up after ~5s. Waits out the async tab-launch job before asserting on its
/// liveness, rather than racing it.
async fn wait_for_session<F>(
    client: &reqwest::Client,
    addr: SocketAddr,
    id: &str,
    pred: F,
) -> serde_json::Value
where
    F: Fn(&serde_json::Value) -> bool,
{
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let session: serde_json::Value = client
            .get(format!("http://{addr}/api/v1/sessions/{id}"))
            .send()
            .await
            .expect("send the request")
            .json()
            .await
            .expect("the response body is JSON");
        if pred(&session) || tokio::time::Instant::now() >= deadline {
            return session;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Poll `/api/v1/workspace` until its `rev` reaches `min_rev`, failing after
/// ~5s. The workspace document is the engine's cached serialization, rebuilt on
/// its periodic spine check, so it trails the live per-session read; a revision
/// is the only thing a client may wait on it for.
async fn wait_for_workspace_rev(
    client: &reqwest::Client,
    addr: SocketAddr,
    min_rev: u64,
) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let workspace: serde_json::Value = client
            .get(format!("http://{addr}/api/v1/workspace"))
            .send()
            .await
            .expect("send the request")
            .json()
            .await
            .expect("the response body is JSON");
        let rev = workspace["rev"]
            .as_u64()
            .expect("the document carries a rev");
        if rev >= min_rev {
            return workspace;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the workspace document never reached revision {min_rev}; it is at {rev}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Assert a change followed as an operation answered `202` with a `Location`
/// naming its record, then read the record in short waits until it has an
/// outcome, the way a client that asked for it does.
async fn followed_outcome(
    client: &reqwest::Client,
    addr: SocketAddr,
    resp: reqwest::Response,
) -> serde_json::Value {
    assert_eq!(resp.status(), 202, "a followed change answers 202");
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .expect("a Location header")
        .to_string();
    let accepted: serde_json::Value = resp.json().await.expect("the response body is JSON");
    assert_eq!(
        location,
        format!(
            "/api/v1/operations/{}",
            accepted["id"]
                .as_str()
                .expect("the accepted operation has an id")
        )
    );
    for _ in 0..15 {
        let record: serde_json::Value = client
            .get(format!("http://{addr}{location}?wait_seconds=2"))
            .send()
            .await
            .expect("send the request")
            .json()
            .await
            .expect("the response body is JSON");
        if record["state"] != "running" {
            return record;
        }
    }
    panic!("the operation at {location} never finished");
}

/// The id of the agent's session-slot tab, as the wire reports it. Never
/// assume it equals the session id: it is a generated tab id that the session
/// row merely points at.
async fn slot_tab_id(client: &reqwest::Client, addr: SocketAddr, id: &str) -> String {
    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/{id}"))
        .send()
        .await
        .expect("send the request")
        .json()
        .await
        .expect("the response body is JSON");
    session["slot_tab_id"]
        .as_str()
        .expect("the spine names the slot tab")
        .to_string()
}

fn tab_has_live_process(session: &serde_json::Value, tab_id: &str) -> bool {
    session["tabs"]
        .as_array()
        .expect("the agent lists its tabs")
        .iter()
        .any(|t| t["id"].as_str() == Some(tab_id) && t["has_live_process"] == true)
}

/// The drop-paste profile a tab launched with rides the SPINE, per tab, and
/// retires with the process.
///
/// It does not ride the BOOTSTRAP document, which a browser refetches only on
/// a config change, so a client's copy would go stale for the whole life of a
/// process: a tab relaunched under a different provider would still be quoted
/// for the previous one until a reconnect. A launch and a termination both
/// refresh the spine, so that is where it belongs, and this drives a REAL
/// launch and a REAL close to say so.
///
/// It also pins the identity half. This harness's `[providers.claude]` block runs
/// the command `cat`, and the published profile must say `cat`: the block NAME is
/// free text and the COMMAND is what says which CLI is reading the paste.
#[tokio::test]
async fn a_launched_tab_publishes_its_drop_paste_profile_on_the_spine() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let support = create_extra_tab(&client, addr, "s1").await;
    let session =
        wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &support)).await;

    let tab = session["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_str() == Some(&support))
        .unwrap_or_else(|| panic!("the launched tab is missing from the spine: {session}"));
    assert_eq!(
        tab["drop_paste"]["form"], "bare",
        "a live tab publishes the form it launched with: {session}"
    );
    assert_eq!(
        tab["drop_paste"]["command_name"], "cat",
        "the CLI is named by the COMMAND the block runs, not by the block's own \
         name (this provider is called claude and runs cat): {session}"
    );

    // The config-derived fallback says the same thing about the command, and it
    // is keyed by the block name because that is what a tab with nothing live
    // has to look itself up by.
    let bootstrap: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/bootstrap"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        bootstrap["provider_drop_paste"]["claude"]["command_name"], "cat",
        "config publishes the command's file name, not the block name: {bootstrap}"
    );
    assert!(
        bootstrap.get("tab_web_dragdrop_paste").is_none(),
        "the per-tab map must not be back on the bootstrap document: {bootstrap}"
    );

    // Close the tab. The process goes, and so does the profile.
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{support}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        202,
        "the record runs until the program exits"
    );
    let session = wait_for_session(&client, addr, "s1", |s| {
        !s["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"].as_str() == Some(&support))
    })
    .await;
    assert!(
        !session["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"].as_str() == Some(&support)),
        "the closed tab is gone from the spine, and its profile with it: {session}"
    );
}

/// Closing the tab in the session slot PROMOTES the next tab in strip order
/// into it: the slot is a pointer, so the sibling keeps its own id, its row and
/// its running process, and merely takes over the slot. The 200 body names it,
/// so the browser can land the user on the tab that is now the agent's first.
#[tokio::test]
async fn delete_slot_tab_promotes_the_next_tab() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let slot = slot_tab_id(&client, addr, "s1").await;
    let sibling = create_extra_tab(&client, addr, "s1").await;

    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{slot}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["promoted"], sibling,
        "the close must name the tab that took the slot: {body}"
    );

    let session = wait_for_session(&client, addr, "s1", |s| {
        s["slot_tab_id"].as_str() == Some(sibling.as_str())
    })
    .await;
    assert_eq!(
        session["slot_tab_id"].as_str(),
        Some(sibling.as_str()),
        "the sibling holds the slot now: {session}"
    );
    assert!(
        !session["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"].as_str() == Some(slot.as_str())),
        "the closed tab is gone: {session}"
    );
    assert!(
        tab_has_live_process(&session, &sibling),
        "the promoted tab keeps the process it already had: {session}"
    );
}

/// Closing the RUNNING first tab names the tab that took its place at once, in
/// the 202 that carries the record while the closed tab's program shuts down, so
/// the browser's strip moves the first place without waiting for the next
/// workspace document.
#[tokio::test]
async fn closing_the_running_first_tab_names_its_successor_at_once() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let launch = client
        .post(format!("http://{addr}/api/v1/sessions/s1/reconnect"))
        .json(&serde_json::json!({ "force": false }))
        .send()
        .await
        .unwrap();
    assert!(launch.status().is_success(), "{}", launch.status());
    let slot = slot_tab_id(&client, addr, "s1").await;
    wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &slot)).await;
    let sibling = create_extra_tab(&client, addr, "s1").await;

    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{slot}"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 202, "its program is still shutting down");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["kind"], "tab.close", "{body}");
    assert_eq!(
        body["promoted"], sibling,
        "the answer names the tab that took the first place: {body}"
    );
    assert_eq!(body["detached"], false, "{body}");
}

/// A tab whose program ignores the close is listed only among the agent's
/// closing tabs; closing it again finds it at its own address, says it is
/// already closing, and with `force_stop=true` stops its program at once, which
/// ends both records with the final's sentence.
#[tokio::test]
async fn a_closing_tab_is_found_again_and_force_stopped_only_when_asked() {
    let (addr, _tmp) = boot_with_claude(ProviderCommandConfig {
        command: "sh".to_string(),
        args: vec![
            "-c".to_string(),
            "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done".to_string(),
        ],
        resume_args: None,
        ..Default::default()
    })
    .await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    wait_for_session(&client, addr, "s1", |s| {
        s["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == tab.as_str() && t["has_output"] == true)
    })
    .await;
    let address = format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}");

    let resp = client.delete(&address).send().await.unwrap();
    assert_eq!(resp.status(), 202);
    let first_close = resp.headers()["location"].to_str().unwrap().to_string();
    let session = wait_for_session(&client, addr, "s1", |_| true).await;
    assert!(
        !session["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == tab.as_str()),
        "a closing tab is not an open one: {session}"
    );
    assert_eq!(session["closing_tabs"][0]["id"], tab.as_str(), "{session}");
    assert_eq!(
        session["closing_tabs"][0]["provider"], "claude",
        "{session}"
    );

    let resp = client
        .delete(format!("{address}?operation=1"))
        .send()
        .await
        .unwrap();
    let again = followed_outcome(&client, addr, resp).await;
    assert!(
        again["message"]
            .as_str()
            .is_some_and(|m| m.contains("is already closing")),
        "{again}"
    );
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s2/tabs/{tab}?force_stop=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404, "the tab is not the other agent's");

    let resp = client
        .delete(format!("{address}?force_stop=true&operation=1"))
        .send()
        .await
        .unwrap();
    let forced = followed_outcome(&client, addr, resp).await;
    let said = forced["message"].as_str().expect("a sentence").to_string();
    assert!(said.contains(" dux force-stopped its program."), "{forced}");
    assert_eq!(
        forced["state"], "succeeded",
        "it did what was asked: {forced}"
    );
    let original: serde_json::Value = client
        .get(format!("http://{addr}{first_close}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(original["message"], said.as_str(), "{original}");
    let session = wait_for_session(&client, addr, "s1", |s| s.get("closing_tabs").is_none()).await;
    assert!(session.get("closing_tabs").is_none(), "{session}");
    let resp = client.delete(&address).send().await.unwrap();
    assert_eq!(resp.status(), 404, "a stopped tab is gone");
}

/// Making an extra tab first moves the pin and nothing else: the session names
/// it as its slot tab, the strip keeps its order, the tab keeps its running
/// process, and the followed record carries the confirmation naming the tab. A
/// tab of another agent is unknown here.
#[tokio::test]
async fn make_first_moves_the_pin_to_a_running_tab_without_reordering() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let slot = slot_tab_id(&client, addr, "s1").await;
    let extra = create_extra_tab(&client, addr, "s1").await;

    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/{extra}/make-first?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;

    assert_eq!(record["state"], "succeeded", "{record}");
    assert_eq!(record["kind"], "tab.make_first", "{record}");
    assert!(
        record["message"]
            .as_str()
            .is_some_and(|m| m.contains("first tab of")),
        "the record says the pin moved: {record}"
    );
    let session = wait_for_session(&client, addr, "s1", |s| {
        s["slot_tab_id"].as_str() == Some(extra.as_str())
    })
    .await;
    assert_eq!(session["slot_tab_id"].as_str(), Some(extra.as_str()));
    let order: Vec<&str> = session["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(order, vec![slot.as_str(), extra.as_str()], "{session}");
    assert!(
        tab_has_live_process(&session, &extra),
        "the tab keeps the process it had: {session}"
    );

    let foreign = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s2/tabs/{extra}/make-first"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 404);
}

/// A reorder names every tab of the agent. The strip the spine publishes then
/// follows it with the slot tab anywhere, the slot pointer stays where it was,
/// and a list that is not the exact set is answered as one sent against a strip
/// that changed.
#[tokio::test]
async fn reordering_tabs_moves_the_slot_tab_without_moving_the_pointer() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let slot = slot_tab_id(&client, addr, "s1").await;
    let extra = create_extra_tab(&client, addr, "s1").await;
    let url = format!("http://{addr}/api/v1/sessions/s1/tabs/reorder");

    let resp = client
        .post(&url)
        .json(&serde_json::json!({ "tab_ids": [extra, slot] }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let min_rev = body["min_workspace_rev"]
        .as_u64()
        .expect("the answer names a revision");

    let session = wait_for_session(&client, addr, "s1", |s| {
        s["tabs"][0]["id"].as_str() == Some(extra.as_str())
    })
    .await;
    assert_eq!(session["tabs"][1]["id"].as_str(), Some(slot.as_str()));
    assert_eq!(session["slot_tab_id"].as_str(), Some(slot.as_str()));
    // The revision named is one that shows the new order: the workspace document
    // is a cached serialization that catches up on the engine's spine check, so
    // it is waited for by revision, and the first one at or past `min_rev`
    // must already carry the new strip.
    let workspace = wait_for_workspace_rev(&client, addr, min_rev).await;
    let in_workspace = workspace["sessions"]
        .as_array()
        .expect("the workspace lists its sessions")
        .iter()
        .find(|s| s["id"].as_str() == Some("s1"))
        .expect("the agent is in the workspace document");
    assert_eq!(
        in_workspace["tabs"][0]["id"].as_str(),
        Some(extra.as_str()),
        "a document at or past the named revision shows the new order: {workspace}"
    );
    assert_eq!(in_workspace["tabs"][1]["id"].as_str(), Some(slot.as_str()));

    let partial = client
        .post(&url)
        .json(&serde_json::json!({ "tab_ids": [slot] }))
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), 409);
    assert_eq!(
        partial.headers()[dux_core::answer::REASON_HEADER],
        "changed"
    );
    assert_eq!(partial.headers()[dux_core::answer::SUBJECT_HEADER], "list");

    for (body, said) in [
        (
            serde_json::json!({ "tab_ids": [slot.clone(), slot.clone()] }),
            "duplicate ids",
        ),
        (serde_json::json!({ "tab_ids": [] }), "got 0"),
    ] {
        let resp = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(resp.status(), 400, "{body}");
        assert_eq!(
            resp.headers()[dux_core::answer::REASON_HEADER],
            "invalid",
            "{body}"
        );
        assert!(
            !resp
                .headers()
                .contains_key(dux_core::answer::SUBJECT_HEADER),
            "{body}"
        );
        let answer: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(answer["error"], "invalid", "{body}: {answer}");
        let message = answer["message"].as_str().expect("a sentence");
        assert!(message.contains(said), "{body}: {message}");
    }

    // A malformed order is told what is wrong with it even when it also names
    // a strip that has moved.
    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "tab_ids": [slot.clone(), slot.clone()],
            "expected_tab_ids": ["a-tab-that-is-gone"],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "invalid");
}

/// The agent's ONLY tab still cannot be closed: an agent always has a slot, and
/// that gesture is the agent's detach rather than a tab close. The engine's own
/// sentence reaches the caller as the refusal's message.
#[tokio::test]
async fn delete_the_only_tab_is_refused_with_the_engine_sentence() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    let slot = slot_tab_id(&client, addr, "s1").await;
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{slot}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "refused", "{body}");
    assert_eq!(
        body["message"],
        dux_core::agent_tabs::ONLY_TAB_CLOSE_REFUSAL,
        "the refusal is the one core-owned sentence, verbatim"
    );

    // The agent is untouched: the refusal stopped nothing.
    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        session["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"].as_str() == Some(slot.as_str())),
        "the only tab is still there: {session}"
    );
}

#[tokio::test]
async fn delete_extra_tab_removes_its_row() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;

    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
        .send()
        .await
        .unwrap();
    // An extra-tab close carries `{ "detached": bool }` (matching the
    // session-slot branch), here beside the record that runs until the tab's
    // program exits, so a caller can learn whether this close detached the
    // agent without a follow-up poll. Here it was the agent's only live tab, so
    // it must report detached.
    assert_eq!(resp.status(), 202);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["detached"], true);
    assert!(
        body.get("promoted").is_none(),
        "an extra tab's close promotes nothing: {body}"
    );

    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tab_ids: Vec<&str> = session["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert!(!tab_ids.contains(&tab.as_str()));

    // Followed as an operation, a close finishes inside the call and names the
    // tab it removed.
    let other = create_extra_tab(&client, addr, "s1").await;
    let resp = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/{other}?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "tab.close");
    assert_eq!(record["state"], "succeeded");
    assert_eq!(record["removed"], serde_json::json!([other]));
}

#[tokio::test]
async fn stopping_or_closing_an_extra_tab_with_a_live_sibling_does_not_detach() {
    // Companion case: closing an extra tab while a sibling (here, the
    // session-slot tab) is still live must report `detached: false`, not just
    // default to `true` because the closed tab itself is gone.
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    // Launch the session-slot tab too, so a live sibling remains after the
    // extra tab closes.
    let launch_resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/reconnect"))
        .json(&serde_json::json!({ "force": false }))
        .send()
        .await
        .unwrap();
    assert!(
        launch_resp.status().is_success(),
        "reconnect should launch the session-slot tab: {}",
        launch_resp.status()
    );
    let slot = slot_tab_id(&client, addr, "s1").await;
    wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &slot)).await;

    // Stopping the extra tab, followed as an operation, ends inside the call:
    // its process is gone, its row stays, and the agent keeps running.
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/{tab}/stop?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "tab.stop");
    assert_eq!(record["state"], "succeeded");
    assert_eq!(
        record["message"],
        "Stopped the Claude 2 tab. Its other tabs are still running."
    );
    let session = wait_for_session(&client, addr, "s1", |_| true).await;
    assert!(!tab_has_live_process(&session, &tab), "{session}");
    assert!(tab_has_live_process(&session, &slot), "{session}");
    assert!(
        session["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"].as_str() == Some(tab.as_str())),
        "a stopped tab keeps its row: {session}"
    );

    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["detached"], false,
        "the session-slot tab is still live, so the agent must not detach"
    );

    // Followed as operations, a stop ends when the agent has exited, and a
    // start ends when its launch comes up.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/kill?operation=1"))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "agent.stop");
    assert_eq!(record["state"], "succeeded");
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/reconnect?operation=1"
        ))
        .json(&serde_json::json!({ "force": false }))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "agent.start");
    assert_eq!(record["state"], "succeeded");
}

#[tokio::test]
async fn cross_session_tab_delete_is_404() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    // The tab belongs to s1; deleting it under s2 must 404 (never cross-session).
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/s2/tabs/{tab}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn patch_tab_rejects_an_unconfigured_provider() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    let resp = client
        .patch(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
        .json(&serde_json::json!({ "provider": "bogus-provider" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(resp.headers()["x-dux-field"], "provider");
}

/// A provider change whose body cannot be read is a malformed request, answered
/// with its reason rather than as a refusal of the provider.
#[tokio::test]
async fn patch_tab_answers_a_malformed_body_as_invalid() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    for body in [r#"{"provider": "#, r#"{"provider": 7}"#] {
        let resp = client
            .patch(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "{body}");
        assert_eq!(
            resp.headers()[dux_core::answer::REASON_HEADER],
            "invalid",
            "{body}"
        );
    }
}

/// A refusal is answered by what the engine says it is, never by its words: a
/// provider whose name reads "unknown tab" is a refused provider, not a missing tab.
#[tokio::test]
async fn a_provider_named_unknown_tab_is_refused_as_a_provider() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    let resp = client
        .patch(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
        .json(&serde_json::json!({ "provider": "unknown tab" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(resp.headers()["x-dux-reason"], "refused");
    assert_eq!(resp.headers()["x-dux-field"], "provider");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["message"],
        dux_core::provider::provider_not_configured("unknown tab").plain()
    );
}

// PATCH retarget success path (the negative, unconfigured-provider case is
// tested separately). `codex` is a default-configured provider. Retargeting a tab
// while its process is still live only PINS the previous provider for display
// (the pane title must not lie about what's on screen until relaunch), so the
// tab is killed (dormant, no live process) first: only then does the tab
// view's `provider` field reflect the persisted retarget directly.
#[tokio::test]
async fn patch_tab_retargets_to_a_valid_provider() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;

    // Wait for the tab's async launch to come up, then detach the whole agent
    // (kills every tab's process but keeps the `agent_tabs` rows) so the tab is
    // dormant before retargeting.
    wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &tab)).await;
    let kill_resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/kill"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        kill_resp.status(),
        202,
        "a stop still shutting tabs down answers its record"
    );
    wait_for_session(&client, addr, "s1", |s| !tab_has_live_process(s, &tab)).await;

    let resp = client
        .patch(format!("http://{addr}/api/v1/sessions/s1/tabs/{tab}"))
        .json(&serde_json::json!({ "provider": "codex" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let retargeted = session["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"].as_str() == Some(tab.as_str()))
        .expect("retargeted tab must still be present");
    assert_eq!(
        retargeted["provider"], "codex",
        "a dormant tab's retarget must be reflected directly (no live-process pin)"
    );
}

// An out-of-bound `:id` must be reported as an unknown SESSION, not an
// unknown TAB: the two checks must not collapse into one tab-worded 404
// regardless of which path segment was actually bad.
#[tokio::test]
async fn delete_tab_with_bad_session_id_is_unknown_session_not_unknown_tab() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let bad_id = "x".repeat(dux_web::rest_common::MAX_ID_LEN + 1);
    let resp = client
        .delete(format!("http://{addr}/api/v1/sessions/{bad_id}/tabs/tab-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers()["x-dux-subject"],
        "session",
        "an out-of-bound session id must be reported as an unknown session"
    );
}

#[tokio::test]
async fn patch_tab_with_bad_session_id_is_unknown_session_not_unknown_tab() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let bad_id = "x".repeat(dux_web::rest_common::MAX_ID_LEN + 1);
    let resp = client
        .patch(format!("http://{addr}/api/v1/sessions/{bad_id}/tabs/tab-1"))
        .json(&serde_json::json!({ "provider": "codex" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers()["x-dux-subject"],
        "session",
        "an out-of-bound session id must be reported as an unknown session"
    );
}

#[tokio::test]
async fn put_focused_tab_persists_and_is_readable_from_the_session() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;

    let resp = client
        .put(format!("http://{addr}/api/v1/sessions/s1/focused-tab"))
        .json(&serde_json::json!({ "tab_id": tab }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["last_focused_tab"], tab);
}

#[tokio::test]
async fn put_focused_tab_null_clears_the_memory() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;
    client
        .put(format!("http://{addr}/api/v1/sessions/s1/focused-tab"))
        .json(&serde_json::json!({ "tab_id": tab }))
        .send()
        .await
        .unwrap();

    let resp = client
        .put(format!("http://{addr}/api/v1/sessions/s1/focused-tab"))
        .json(&serde_json::json!({ "tab_id": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["last_focused_tab"], serde_json::Value::Null);
}

#[tokio::test]
async fn put_focused_tab_rejects_a_tab_owned_by_another_session() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let foreign_tab = create_extra_tab(&client, addr, "s2").await;

    let resp = client
        .put(format!("http://{addr}/api/v1/sessions/s1/focused-tab"))
        .json(&serde_json::json!({ "tab_id": foreign_tab }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Normalized to no-memory rather than an error, matching the engine's
    // silent-normalization contract for a foreign/unknown tab id.
    let session: serde_json::Value = client
        .get(format!("http://{addr}/api/v1/sessions/s1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["last_focused_tab"], serde_json::Value::Null);
}

#[tokio::test]
async fn put_focused_tab_with_bad_session_id_is_unknown_session() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let bad_id = "x".repeat(dux_web::rest_common::MAX_ID_LEN + 1);
    let resp = client
        .put(format!(
            "http://{addr}/api/v1/sessions/{bad_id}/focused-tab"
        ))
        .json(&serde_json::json!({ "tab_id": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(resp.headers()["x-dux-subject"], "session");
}

/// An extra tab's PTY socket under the WRONG session id is rejected before the
/// upgrade, while the owning session connects: the socket counterpart to the
/// REST `cross_session_tab_delete_is_404` check.
#[tokio::test]
async fn nested_tab_pty_socket_enforces_session_ownership() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;

    let owning =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab}/pty"))
            .await;
    assert!(
        owning.is_ok(),
        "the owning session's tab socket should connect"
    );
    drop(owning);

    let foreign =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s2/tabs/{tab}/pty"))
            .await;
    assert!(
        foreign.is_err(),
        "a tab addressed under the wrong session must be rejected before upgrade"
    );
}

/// One session's SLOT tab is refused at ANOTHER session's per-tab address.
///
/// `both_address_forms_of_the_slot_tab_reach_the_same_pty` covers the same id
/// dialled under its OWN session, which is what makes this a test about
/// ownership rather than about the address being unknown.
#[tokio::test]
async fn nested_tab_pty_socket_refuses_another_sessions_slot_tab() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();

    // A real, resolvable tab id that simply does not belong to `s1`, so the
    // refusal can only come from the ownership check.
    let foreign = tokio_tungstenite::connect_async(format!(
        "ws://{addr}/ws/sessions/s1/tabs/{}/pty",
        slot_tab_id(&client, addr, "s2").await
    ))
    .await;
    assert!(
        foreign.is_err(),
        "another session's slot tab must be rejected before upgrade"
    );
}

#[tokio::test]
async fn tab_pty_socket_cap_refuses_beyond_the_per_agent_limit() {
    // Per-agent cap of one live tab socket.
    let (addr, _tmp) = boot_with_tab_per_agent(1).await;
    let client = reqwest::Client::new();
    let tab1 = create_extra_tab(&client, addr, "s1").await;
    let tab2 = create_extra_tab(&client, addr, "s1").await;

    // The first tab socket for agent s1 connects and is held open.
    let sock1 =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab1}/pty"))
            .await;
    assert!(
        sock1.is_ok(),
        "first tab socket for the agent should connect"
    );
    let sock1 = sock1.unwrap().0;

    // A second concurrent tab socket for the SAME agent exceeds the per-agent
    // sub-quota and is refused before upgrade (503 -> connect_async errors).
    let sock2 =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab2}/pty"))
            .await;
    assert!(
        sock2.is_err(),
        "a second concurrent tab socket for the same agent must be refused at the per-agent cap"
    );

    // Closing the first frees the agent's slot; a new tab socket then succeeds,
    // proving the guard's Drop decrement runs. Retry briefly for the async close.
    drop(sock1);
    let mut reconnected = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab2}/pty"))
            .await
            .is_ok()
        {
            reconnected = true;
            break;
        }
    }
    assert!(
        reconnected,
        "after closing the first tab socket the freed slot should allow a new one"
    );
}

// The socket-reap behavior for a whole-agent kill is tested in
// `ws_transport.rs::tearing_down_agent_pty_closes_its_attached_socket`; this
// exercises the single-tab close path: `DELETE .../tabs/:tab` on an EXTRA
// tab must proactively close that tab's own nested PTY socket (not merely go
// quiet), and the per-agent socket sub-quota slot it held must be released,
// not leaked.
#[tokio::test]
async fn deleting_a_tab_closes_its_attached_socket_and_frees_the_sub_quota() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    // Per-agent cap of one live tab socket, so a stuck/leaked slot from the
    // deleted tab would be directly observable: a second tab's socket would
    // never be able to connect.
    let (addr, _tmp) = boot_with_tab_per_agent(1).await;
    let client = reqwest::Client::new();
    let tab = create_extra_tab(&client, addr, "s1").await;

    let (mut ws, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab}/pty"))
            .await
            .expect("connect the tab's pty socket");

    // Delete just this tab (not the whole agent), going ahead over the socket
    // attached to it.
    let del = client
        .delete(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/{tab}?force_connected=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 202, "the record runs until the program exits");

    // The socket must close on its own (Close frame or stream end), not merely
    // go quiet.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut closed = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) =
            tokio::time::timeout(std::time::Duration::from_millis(300), ws.next()).await
        {
            closed = true;
            break;
        }
    }
    assert!(
        closed,
        "the deleted tab's pty socket was not proactively closed"
    );

    // The per-agent sub-quota slot the deleted tab's socket held must be
    // released: a brand-new tab's socket must be able to connect under the
    // same cap of 1, proving nothing was leaked.
    let tab2 = create_extra_tab(&client, addr, "s1").await;
    let mut reconnected = false;
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab2}/pty"))
            .await
            .is_ok()
        {
            reconnected = true;
            break;
        }
    }
    assert!(
        reconnected,
        "deleting a tab must free its per-agent socket sub-quota slot"
    );
}

/// A socket passes the auth layer once, at its upgrade, so every established
/// socket, the events stream and every PTY alike, must close itself the moment
/// its client stops being allowed. Here a password is set and this machine
/// stops being trusted (a Funnel to dux appears, or dux can no longer confirm
/// there is none): each socket closes with 4401, the code the browser answers
/// with its login page, and a new one is accepted and closed the same way.
#[tokio::test]
async fn every_established_socket_closes_when_its_client_stops_being_allowed() {
    use dux_web::exposure::{ExposureCell, FunnelState};
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;

    async fn closes_signed_out<S>(ws: &mut S, what: &str)
    where
        S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
    {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(300), ws.next()).await {
                Ok(Some(Ok(Message::Close(Some(frame))))) => {
                    assert_eq!(u16::from(frame.code), 4401, "{what}");
                    return;
                }
                Ok(Some(Ok(Message::Close(None)) | Err(_)) | None) => {
                    panic!("the {what} socket ended without the auth close code")
                }
                _ => {}
            }
        }
        panic!("the {what} socket stayed open after its client stopped being allowed");
    }

    for distrusted in [FunnelState::Funnel, FunnelState::Unconfirmed] {
        let exposure = ExposureCell::new(FunnelState::Open);
        let cell = exposure.clone();
        let (addr, _tmp) = boot_full(
            dux_core::config::DEFAULT_MAX_WEBSOCKET_TABS_PER_AGENT,
            Some("orbit velvet quarry lantern cobalt"),
            move |params| params.with_live_exposure(cell),
        )
        .await;
        let client = reqwest::Client::new();
        let tab = create_extra_tab(&client, addr, "s1").await;

        let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
            .await
            .expect("connect the events socket");
        let (mut pty, _) =
            tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{tab}/pty"))
                .await
                .expect("connect the tab's pty socket");

        exposure.set_funnel(distrusted);
        closes_signed_out(&mut events, "events").await;
        closes_signed_out(&mut pty, "pty").await;
        let (mut again, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
            .await
            .expect("a new socket is accepted, so the browser hears why it closes");
        closes_signed_out(&mut again, "new events").await;
    }
}

// The ASYNC launch-failure path, as opposed to the synchronous 400 for an
// unconfigured provider: a provider whose command is a nonexistent binary
// cannot come up live the way `cat` always does. The create call still 201s
// (the row is
// minted synchronously; only the launch is async), but the tab must never
// reach `has_live_process`, and the failure must be surfaced by removing the
// dead row rather than leaving a tab that looks alive but never is.
#[tokio::test]
async fn tab_with_a_failing_async_launch_never_looks_live_and_is_cleaned_up() {
    let (addr, _tmp) = boot_with_broken_provider().await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs"))
        .json(&serde_json::json!({ "provider": "broken" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        201,
        "create still 201s; only the launch is async"
    );
    let body: serde_json::Value = resp.json().await.unwrap();
    let tab = body["tab_id"].as_str().unwrap().to_string();

    // Poll until the row is gone (the fresh-create failure path deletes it) or
    // time out. Throughout, it must never report a live process.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut saw_row_removed = false;
    loop {
        let session: serde_json::Value = client
            .get(format!("http://{addr}/api/v1/sessions/s1"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tabs = session["tabs"].as_array().unwrap();
        if let Some(row) = tabs.iter().find(|t| t["id"].as_str() == Some(tab.as_str())) {
            assert_ne!(
                row["has_live_process"], true,
                "a tab whose launch failed must never look live"
            );
        } else {
            saw_row_removed = true;
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        saw_row_removed,
        "a fresh tab whose first launch failed must be cleaned up, not left as a \
         permanently dead-looking row"
    );

    // Followed as an operation, the same create fails, and a tab that was
    // removed again is not reported as created.
    let resp = client
        .post(format!("http://{addr}/api/v1/sessions/s1/tabs?operation=1"))
        .json(&serde_json::json!({ "provider": "broken" }))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["state"], "failed");
    assert_eq!(record["created"], serde_json::json!([]));
    assert!(
        record["message"]
            .as_str()
            .unwrap()
            .starts_with("Tab launch failed for "),
        "{record}"
    );
}

/// A failed launch is published per tab as `last_run_failed`, and the explicit
/// start route is what gets past it. That pair is the whole loop-breaker:
/// selecting a healthy dormant tab starts it in one click, while a tab that
/// keeps failing waits for a press instead of relaunching itself forever.
#[tokio::test]
async fn a_failed_launch_is_published_and_an_explicit_start_tries_again() {
    let (addr, _tmp) =
        boot_with_broken_provider_and_claude("/nonexistent/dux-test-broken-provider-binary").await;
    let client = reqwest::Client::new();

    let start = || {
        client
            .post(format!(
                "http://{addr}/api/v1/sessions/s1/tabs/s1-slot/start"
            ))
            .send()
    };

    assert_eq!(
        start().await.unwrap().status(),
        202,
        "the press is accepted, with the record of the launch it started"
    );
    let session = wait_for_session(&client, addr, "s1", |s| {
        s["tabs"][0]["last_run_failed"] == true
    })
    .await;
    assert_eq!(
        session["tabs"][0]["last_run_failed"], true,
        "a launch that never came up must be published as the tab's last run failing"
    );
    assert_ne!(session["tabs"][0]["has_live_process"], true);

    // The press is the way past the verdict: it is accepted again (the passive
    // socket path is what refuses), and the launch it dispatches fails again,
    // so the verdict comes back rather than being lost.
    assert_eq!(start().await.unwrap().status(), 202);
    let session = wait_for_session(&client, addr, "s1", |s| {
        s["tabs"][0]["last_run_failed"] == true
    })
    .await;
    assert_eq!(session["tabs"][0]["last_run_failed"], true);

    // Followed as an operation, the press ends when that launch reports, and
    // a launch that never came up is a failure.
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/s1-slot/start?operation=1"
        ))
        .send()
        .await
        .unwrap();
    let record = followed_outcome(&client, addr, resp).await;
    assert_eq!(record["kind"], "tab.start");
    assert_eq!(record["state"], "failed");
}

/// The start and stop routes answer about the tab, not about a guess: an id
/// that is not a tab of the path session is a 404, the same as every other tab
/// verb.
#[tokio::test]
async fn start_and_stop_refuse_a_tab_that_is_not_the_sessions() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let other = create_extra_tab(&client, addr, "s2").await;
    for verb in ["start", "stop"] {
        let resp = client
            .post(format!(
                "http://{addr}/api/v1/sessions/s1/tabs/{other}/{verb}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 404, "{verb}");
    }
}

/// Both address forms of the session-slot tab reach the SAME pty.
///
/// The bare per-agent form (`/ws/sessions/:id/pty`) is a convenience alias; the
/// per-tab form (`/ws/sessions/:id/tabs/:tab/pty`) is the stable address every
/// owned tab now answers at, the slot tab included. Nothing weaker than a real
/// round trip proves it: this writes through one form and reads the echo on the
/// other, in both directions. The harness's `claude` provider is `cat`, so bytes
/// written to the child come back out of it and reach every attached subscriber.
#[tokio::test]
async fn both_address_forms_of_the_slot_tab_reach_the_same_pty() {
    /// Write `line` on `writer` and wait for it to come back on `reader`,
    /// retrying the write: input is gated on pty ownership, and a previous
    /// socket's ownership is released asynchronously when it drops.
    async fn write_here_read_there(writer_url: &str, reader_url: &str, line: &str) -> bool {
        let (mut writer, _) = tokio_tungstenite::connect_async(writer_url)
            .await
            .unwrap_or_else(|e| panic!("connect {writer_url}: {e}"));
        let (mut reader, _) = tokio_tungstenite::connect_async(reader_url)
            .await
            .unwrap_or_else(|e| panic!("connect {reader_url}: {e}"));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut seen = String::new();
        while tokio::time::Instant::now() < deadline {
            writer
                .send(tokio_tungstenite::tungstenite::Message::Binary(
                    format!("{line}\n").into_bytes().into(),
                ))
                .await
                .unwrap();
            let until = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
            while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(until, reader.next()).await {
                if let tokio_tungstenite::tungstenite::Message::Binary(b) = msg {
                    seen.push_str(&String::from_utf8_lossy(&b));
                }
                if seen.contains(line) {
                    return true;
                }
            }
        }
        false
    }

    use futures_util::{SinkExt, StreamExt};

    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    // Launch the session-slot tab so both forms have a live child to talk to.
    let launch = client
        .post(format!("http://{addr}/api/v1/sessions/s1/reconnect"))
        .json(&serde_json::json!({ "force": false }))
        .send()
        .await
        .unwrap();
    assert!(launch.status().is_success(), "reconnect should launch s1");
    let slot = slot_tab_id(&client, addr, "s1").await;
    assert_ne!(
        slot, "s1",
        "the slot tab is a generated id the session points at, not the session id"
    );
    wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &slot)).await;

    let bare = format!("ws://{addr}/ws/sessions/s1/pty");
    // The slot tab's own stable address. The bare form has to resolve it through
    // the session's pointer, which is the whole point of the round trip below.
    let per_tab = format!("ws://{addr}/ws/sessions/s1/tabs/{slot}/pty");

    assert!(
        write_here_read_there(&per_tab, &bare, "alphaslot").await,
        "a write through the per-tab form must reach the pty the bare form streams"
    );
    assert!(
        write_here_read_there(&bare, &per_tab, "betaslot").await,
        "a write through the bare form must reach the pty the per-tab form streams"
    );
}

/// Write `line` through `writer` until `same` sees it, then report whether
/// `other` saw it too. `same` and `other` are sockets opened at two different
/// tabs' own addresses, so this says which tab `writer` is attached to.
async fn attached_to_same_not_other(writer_url: &str, same_url: &str, other_url: &str, line: &str) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let (mut writer, _) = tokio_tungstenite::connect_async(writer_url)
        .await
        .unwrap_or_else(|e| panic!("connect {writer_url}: {e}"));
    let (mut same, _) = tokio_tungstenite::connect_async(same_url)
        .await
        .unwrap_or_else(|e| panic!("connect {same_url}: {e}"));
    let (mut other, _) = tokio_tungstenite::connect_async(other_url)
        .await
        .unwrap_or_else(|e| panic!("connect {other_url}: {e}"));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut seen_same = String::new();
    let mut seen_other = String::new();
    while !seen_same.contains(line) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{writer_url} never reached the tab at {same_url}; the tab at {other_url} saw {seen_other:?}"
        );
        writer
            .send(Message::Binary(format!("{line}\n").into_bytes().into()))
            .await
            .expect("write through the socket");
        let until = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
        while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(until, same.next()).await {
            if let Message::Binary(b) = msg {
                seen_same.push_str(&String::from_utf8_lossy(&b));
            }
        }
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout(std::time::Duration::from_millis(50), other.next()).await
        {
            if let Message::Binary(b) = msg {
                seen_other.push_str(&String::from_utf8_lossy(&b));
            }
        }
    }
    let until = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(until, other.next()).await {
        if let Message::Binary(b) = msg {
            seen_other.push_str(&String::from_utf8_lossy(&b));
        }
    }
    assert!(
        !seen_other.contains(line),
        "{writer_url} is attached to the tab at {other_url}, not the one at {same_url}"
    );
}

/// The address a browser pane dials for a tab names that tab, so a pane that
/// shows the old first tab and (re)connects after the pin moved elsewhere is
/// still attached to the tab it shows. The bare per-agent alias resolves the
/// pin when the socket opens, which after the move is the other tab: a pane
/// that dialled it would show one tab and stream and type into another.
#[tokio::test]
async fn a_pane_dialled_for_the_old_first_tab_after_the_pin_moved_is_attached_to_it() {
    let (addr, _tmp) = boot().await;
    let client = reqwest::Client::new();
    let launch = client
        .post(format!("http://{addr}/api/v1/sessions/s1/reconnect"))
        .json(&serde_json::json!({ "force": false }))
        .send()
        .await
        .unwrap();
    assert!(launch.status().is_success(), "reconnect should launch s1");
    let old_first = slot_tab_id(&client, addr, "s1").await;
    wait_for_session(&client, addr, "s1", |s| tab_has_live_process(s, &old_first)).await;
    let new_first = create_extra_tab(&client, addr, "s1").await;
    let resp = client
        .post(format!(
            "http://{addr}/api/v1/sessions/s1/tabs/{new_first}/make-first?operation=1"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        followed_outcome(&client, addr, resp).await["state"],
        "succeeded"
    );
    let session = wait_for_session(&client, addr, "s1", |s| {
        s["slot_tab_id"].as_str() == Some(new_first.as_str())
    })
    .await;
    assert_eq!(session["slot_tab_id"].as_str(), Some(new_first.as_str()));

    let old_address = format!("ws://{addr}/ws/sessions/s1/tabs/{old_first}/pty");
    let new_address = format!("ws://{addr}/ws/sessions/s1/tabs/{new_first}/pty");
    // A pane dials the tab it shows at that tab's own address.
    let pane = old_address.clone();
    attached_to_same_not_other(&pane, &old_address, &new_address, "paneline").await;
    attached_to_same_not_other(
        &format!("ws://{addr}/ws/sessions/s1/pty"),
        &new_address,
        &old_address,
        "aliasline",
    )
    .await;
}

/// The first tab dialled at its own address is admitted like the bare alias:
/// it takes no place in the per-agent quota on extra-tab sockets, which a
/// browser showing the agent's first tab would otherwise use up.
#[tokio::test]
async fn the_first_tab_at_its_own_address_is_outside_the_per_agent_tab_quota() {
    let (addr, _tmp) = boot_with_tab_per_agent(1).await;
    let client = reqwest::Client::new();
    let slot = slot_tab_id(&client, addr, "s1").await;
    let extra = create_extra_tab(&client, addr, "s1").await;

    let (_extra_socket, _) =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{extra}/pty"))
            .await
            .expect("the extra tab's socket fills the agent's quota");
    let first =
        tokio_tungstenite::connect_async(format!("ws://{addr}/ws/sessions/s1/tabs/{slot}/pty"))
            .await;
    assert!(
        first.is_ok(),
        "the first tab's own address is refused with the extra-tab quota full: {:?}",
        first.err()
    );
}
