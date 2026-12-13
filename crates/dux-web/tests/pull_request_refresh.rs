//! End-to-end test for `POST /api/v1/sessions/:id/pull-requests/refresh`,
//! written as the journey a person takes when a pull request they just merged
//! still shows as open in the web UI and they ask for a refresh.
//!
//! `gh` is a stand-in script: it answers the host probe, and its GraphQL answer
//! for the agent's pull request says open until the test drops a marker file,
//! then merged under a new title.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use dux_core::gh::GithubHostPolicy;
use dux_core::gh::probe_test_support::stand_in_gh;
use dux_core::model::{AgentPr, GhStatus, PrInfo, PrPrefs, PrState};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::engine_actor::spawn_engine_thread_with_tick;
use futures_util::StreamExt;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::TEST_ENGINE_TICK;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

const HOST: &str = "dux-stand-in.invalid";

type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The stand-in `gh`: `auth status` reports [`HOST`] signed in, and `api`
/// answers #77 as open, or as merged and retitled once `merged` exists.
fn stand_in(root: &Path) -> std::path::PathBuf {
    let auth = format!(
        r#"{{"hosts":{{"{HOST}":[{{"state":"success","active":true,"host":"{HOST}","gitProtocol":"ssh"}}]}}}}"#
    );
    let answer = |state: &str, title: &str| {
        format!(
            r#"{{"data":{{"rateLimit":{{"cost":1,"remaining":5000,"resetAt":"2026-12-07T00:00:00Z"}},"r0":{{"q0_num":{{"number":77,"state":"{state}","isDraft":false,"title":"{title}","url":"https://{HOST}/acme/repo/pull/77","headRefName":"feature","repository":{{"nameWithOwner":"acme/repo"}}}}}}}}}}"#
        )
    };
    let marker = root.join("merged");
    let body = format!(
        "case \"$1\" in\n  auth) printf '%s' '{auth}' ;;\n  api) if [ -e '{marker}' ]; then printf '%s' '{merged}'; else printf '%s' '{open}'; fi ;;\n  *) exit 1 ;;\nesac\n",
        marker = marker.display(),
        merged = answer("MERGED", "Shipped"),
        open = answer("OPEN", "Attached"),
    );
    stand_in_gh(root, &body)
}

/// Boot a server with one standalone agent `sa1` that has pull request #77
/// attached, open, with the GitHub integration on.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with(PrState::Open).await
}

/// [`boot`] with the attached pull request in `state`, already refreshed once.
async fn boot_with(state: PrState) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let paths = paths_in(&root);
    std::fs::create_dir_all(&paths.worktrees_root).expect("create the test directory");
    let folder = root.join("folder");
    std::fs::create_dir_all(&folder).expect("create the agent's folder");
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open the session store");
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "sa1".to_string(),
                slot_tab_id: "sa1-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some("sa1-title".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(folder.to_string_lossy()),
                ),
            })
            .expect("save the test agent");
        let mut row = AgentPr::found(
            &PrInfo {
                number: 77,
                state,
                title: "Attached".to_string(),
                url: format!("https://{HOST}/acme/repo/pull/77"),
                host: HOST.to_string(),
                owner_repo: "acme/repo".to_string(),
                ..PrInfo::default()
            },
            now,
        );
        row.found = false;
        row.attached = true;
        row.last_refreshed_at = Some(now);
        store
            .replace_agent_prs("sa1", &[row], &PrPrefs::default())
            .expect("save the attached pull request");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.github_integration_enabled = true;
    engine.gh_probe.program = stand_in(&root).into();
    engine.gh_status = GhStatus::Available;
    engine.set_github_host_policy(GithubHostPolicy::Hosts([HOST.to_string()].into()));
    engine.seed_pull_requests_from_store();
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let addr = serve_on_loopback(router(handle)).await;
    (addr, tmp)
}

async fn connect_events(addr: SocketAddr) -> ClientWs {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws/events"))
        .await
        .expect("open the websocket");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(500), ws.next()).await
            && let Ok(t) = m.into_text()
            && t.contains("\"event\":\"connected\"")
        {
            return ws;
        }
    }
    panic!("never received the connected frame");
}

/// The first `status` frame `pick` accepts within the window, parsed.
async fn status_frame(
    ws: &mut ClientWs,
    pick: impl Fn(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(t) = m.into_text()
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            && v["event"] == "status"
            && pick(&v)
        {
            return Some(v);
        }
    }
    None
}

/// The state and title the workspace document shows for `sa1`'s #77.
async fn shown(addr: SocketAddr) -> Option<(String, String)> {
    let doc: serde_json::Value = reqwest::get(format!("http://{addr}/api/v1/workspace"))
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let session = doc["sessions"]
        .as_array()?
        .iter()
        .find(|s| s["id"] == "sa1")?
        .clone();
    let pr = session["prs"]
        .as_array()?
        .iter()
        .find(|pr| pr["number"] == 77)?
        .clone();
    Some((
        pr["state"].as_str()?.to_string(),
        pr["title"].as_str()?.to_string(),
    ))
}

async fn refresh(addr: SocketAddr, id: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/sessions/{id}/pull-requests/refresh"
        ))
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("refresh")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_shows_a_just_merged_pull_request_and_says_so() {
    let (addr, tmp) = boot().await;
    let mut ws = connect_events(addr).await;
    assert_eq!(
        shown(addr).await,
        Some(("open".to_string(), "Attached".to_string()))
    );

    std::fs::write(tmp.path().join("merged"), "").expect("merge on GitHub");
    let resp = refresh(addr, "sa1").await;
    assert!(resp.status().is_success(), "{}", resp.status());

    let busy = status_frame(&mut ws, |v| {
        v["tone"] == "busy"
            && v["message"]
                .as_str()
                .is_some_and(|m| m.contains("Refreshing the pull request information"))
    })
    .await
    .expect("the refresh shows a busy");
    let key = busy["key"].as_str().expect("the busy is keyed").to_string();
    let done = status_frame(&mut ws, |v| v["key"] == key.as_str() && v["tone"] != "busy")
        .await
        .expect("the refresh ends under the busy's key");
    assert_eq!(done["tone"], "info", "{done}");

    assert_eq!(
        shown(addr).await,
        Some(("merged".to_string(), "Shipped".to_string())),
        "the workspace shows what GitHub answered without a reload"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_of_only_merged_pull_requests_says_it_asked_github_nothing() {
    let (addr, _tmp) = boot_with(PrState::Merged).await;
    let mut ws = connect_events(addr).await;

    let resp = refresh(addr, "sa1").await;
    assert!(resp.status().is_success(), "{}", resp.status());

    let busy = status_frame(&mut ws, |v| v["tone"] == "busy")
        .await
        .expect("the refresh shows a busy");
    let key = busy["key"].as_str().expect("the busy is keyed").to_string();
    let done = status_frame(&mut ws, |v| v["key"] == key.as_str() && v["tone"] != "busy")
        .await
        .expect("the refresh ends under the busy's key");
    let message = done["message"].as_str().expect("a message");
    assert!(message.contains("asked GitHub nothing"), "{done}");
    assert!(!message.contains("Refreshed"), "{done}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refresh_of_an_unknown_agent_is_not_found() {
    let (addr, _tmp) = boot().await;
    let resp = refresh(addr, "nobody").await;
    assert_eq!(resp.status().as_u16(), 404);
}
