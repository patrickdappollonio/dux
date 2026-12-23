//! The server refuses a request that would change a row of the agents list
//! another device drives, whoever sends it: `423 Locked` naming the driver.
//! The driver itself, anybody while nobody drives, and a request that says to
//! go ahead over everybody (`force_connected=true`) are let through. A request
//! is the driver's when it names the page id the driving terminal sockets
//! opened with, whatever that page's events socket is doing.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

use dux_core::config::{ProjectConfig, ProviderCommandConfig};
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use dux_web::server::router;
use engine_tick::spawn_test_engine;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";
const SAFARI: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 \
                      (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

/// A server with project `p1` and agent `s1`, whose working copy is a git
/// repository with one committed file, `f.txt`, changed on disk. `s1` runs
/// `claude` and has run the user's own provider `mytool` before.
async fn boot() -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with_terminal("cat", &[]).await
}

/// [`boot`], with every terminal running `command` with `args`.
async fn boot_with_terminal(
    command: &str,
    args: &[&str],
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    boot_with(("cat", &[]), (command, args)).await
}

/// [`boot`], with `claude` and `mytool` running `provider` and every terminal
/// running `terminal`, each a command and its arguments.
async fn boot_with(
    provider: (&str, &[&str]),
    terminal: (&str, &[&str]),
) -> (SocketAddr, dux_core::test_scratch::ScratchDir) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&root)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(root.join("f.txt"), "one\n").expect("write the file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(root.join("f.txt"), "two\n").expect("change the file");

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
                env: BTreeMap::new(),
            })
            .expect("save the test project");
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: None,
                started_providers: vec!["mytool".to_string()],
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
                        worktree_path: root.to_string_lossy().into_owned(),
                    },
                ),
            })
            .expect("save the test agent");
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    for name in ["claude", "mytool"] {
        engine.config.providers.commands.insert(
            name.to_string(),
            ProviderCommandConfig {
                command: provider.0.to_string(),
                args: provider.1.iter().map(|arg| (*arg).to_string()).collect(),
                ..Default::default()
            },
        );
    }
    engine.config.terminal.command = terminal.0.to_string();
    engine.config.terminal.args = terminal.1.iter().map(|arg| (*arg).to_string()).collect();
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;
    (addr, tmp)
}

async fn connect(addr: SocketAddr, path: &str, user_agent: &str) -> (ClientWs, serde_json::Value) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("build the websocket request");
    request.headers_mut().insert(
        "user-agent",
        user_agent.parse().expect("a valid user agent header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("open the websocket");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(Duration::from_millis(200), ws.next()).await
            && let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text)
            && frame["event"] == "connected"
        {
            return (ws, frame);
        }
    }
    panic!("{path} never sent its connected frame");
}

/// A page id no other page of this test run has.
fn mint_page_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{:032x}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// One browser page: the id its terminal sockets name, its events socket and
/// the terminal sockets it has open.
struct Page {
    id: String,
    events: String,
    user_agent: &'static str,
    events_socket: Option<ClientWs>,
    sockets: Vec<ClientWs>,
}

impl Page {
    async fn open(addr: SocketAddr, user_agent: &'static str) -> Self {
        let (socket, hello) = connect(addr, "/ws/events", user_agent).await;
        Self {
            id: mint_page_id(),
            events: hello["id"].as_str().expect("an events id").to_string(),
            user_agent,
            events_socket: Some(socket),
            sockets: Vec::new(),
        }
    }

    /// Open the terminal socket at `path` as part of this page.
    async fn show(&mut self, addr: SocketAddr, path: &str) -> usize {
        let (socket, _) = connect(
            addr,
            &format!("{path}?events={}&page={}", self.events, self.id),
            self.user_agent,
        )
        .await;
        self.sockets.push(socket);
        self.sockets.len() - 1
    }

    /// Open the terminal socket at `path` before this page's events socket has
    /// told it its id, so the socket names the page alone.
    async fn show_before_its_events_id(&mut self, addr: SocketAddr, path: &str) -> usize {
        let (socket, _) = connect(addr, &format!("{path}?page={}", self.id), self.user_agent).await;
        self.sockets.push(socket);
        self.sockets.len() - 1
    }

    /// Type into socket `index`, which claims a row nobody drives.
    async fn type_into(&mut self, index: usize) {
        self.sockets[index]
            .send(Message::Binary(b"hello\n".to_vec().into()))
            .await
            .expect("type");
    }

    async fn take_over(&mut self, index: usize) {
        self.sockets[index]
            .send(Message::Text(
                r#"{"rows":30,"cols":100,"takeover":true}"#.into(),
            ))
            .await
            .expect("take over");
    }
}

/// Wait until the connections listing says `events` drives `count` of what it
/// has open.
async fn wait_until_driving(addr: SocketAddr, events: &str, count: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let listed: serde_json::Value =
            reqwest::get(format!("http://{addr}/api/v1/server/connections"))
                .await
                .expect("GET connections")
                .json()
                .await
                .expect("a JSON listing");
        let driving = listed
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["id"] == events)
            .flat_map(|entry| entry["attachments"].as_array().cloned().unwrap_or_default())
            .filter(|attachment| attachment["driving"] == true)
            .count();
        if driving == count {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{events} drives {driving} of its panes, not {count}: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Who a request is sent as.
#[derive(Clone, Copy)]
enum As<'a> {
    /// A client with no connection: the command line, a direct call.
    Nobody,
    /// A browser page naming this page id, or these, comma separated.
    Page(&'a str),
    /// A request naming this events id and no page.
    Events(&'a str),
    /// A client with no connection saying to go ahead over everybody.
    Forcing,
}

async fn send(
    addr: SocketAddr,
    method: &Method,
    path: &str,
    body: Option<&serde_json::Value>,
    sender: As<'_>,
) -> (u16, String) {
    let force = match (matches!(sender, As::Forcing), path.contains('?')) {
        (false, _) => "",
        (true, false) => "?force_connected=true",
        (true, true) => "&force_connected=true",
    };
    let mut request =
        reqwest::Client::new().request(method.clone(), format!("http://{addr}{path}{force}"));
    match sender {
        As::Page(page) => request = request.header("x-dux-page", page),
        As::Events(events) => request = request.header("x-connection-id", events),
        As::Nobody | As::Forcing => {}
    }
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().await.expect("send the request");
    let status = response.status().as_u16();
    (status, response.text().await.unwrap_or_default())
}

async fn create_terminal(addr: SocketAddr, path: &str) -> String {
    create_terminal_as(addr, path, As::Nobody).await.0
}

/// A terminal made at `path` by `sender`, with the row it is a tab of when it
/// is a project or standalone terminal.
async fn create_terminal_as(
    addr: SocketAddr,
    path: &str,
    sender: As<'_>,
) -> (String, Option<String>) {
    let (status, body) = send(addr, &Method::POST, path, None, sender).await;
    assert_eq!(status, 201, "{path}: {body}");
    let created: serde_json::Value = serde_json::from_str(&body).expect("a created terminal");
    (
        created["terminal_id"]
            .as_str()
            .expect("a terminal id")
            .to_string(),
        created["row_id"].as_str().map(str::to_string),
    )
}

fn assert_refused(what: &str, answer: &(u16, String)) {
    let (status, body) = answer;
    assert_eq!(*status, 423, "{what}: {body}");
    assert!(
        body.contains("Firefox on Linux"),
        "{what} names the driver: {body}"
    );
    assert!(body.contains("did not make the change"), "{what}: {body}");
}

/// Whether a handler changes a row a device may be driving.
enum Decision {
    /// Refused while another device drives a row the request would change:
    /// the one it names, or one it reaches (an agent a project removal ends,
    /// an agent whose folder a write lands in).
    Gated,
    /// Refused like [`Decision::Gated`] for rows the request reaches only
    /// through what it names (the agent or terminal a named program runs
    /// under), which the walk here cannot build; the test named proves it.
    GatedThrough(&'static str),
    /// Open to everybody, for this reason.
    Open(&'static str),
}

const READ: Decision = Decision::Open("a read sent as a POST");
const CONFIG: Decision = Decision::Open("config and preferences");
const PROJECT: Decision = Decision::Open("project settings, and adding a project");
const WORKTREE_MANAGER: Decision = Decision::Open(
    "removes a working copy or leftover folder no agent has; one an agent has is refused by the \
     manager's own admission",
);
const PULL_REQUESTS: Decision = Decision::Open("pull-request bookkeeping");
const NEW_ROW: Decision = Decision::Open("makes a new row nobody drives yet");
const LIST_ORDER: Decision = Decision::Open("where rows sit in the list");
const SIGN_IN: Decision = Decision::Open("signing in and out");

/// Every handler a route registers under a changing method, with its decision.
/// A handler missing here fails `every_changing_route_has_a_decision`.
const DECISIONS: &[(&str, Decision)] = &[
    ("create_tab", Decision::Gated),
    ("reorder_tabs", Decision::Gated),
    ("delete_tab", Decision::Gated),
    ("retarget_tab", Decision::Gated),
    ("start_tab", Decision::Gated),
    ("stop_tab", Decision::Gated),
    ("new_conversation", Decision::Gated),
    ("make_tab_first", Decision::Gated),
    ("create_terminal", Decision::Gated),
    ("delete_terminal", Decision::Gated),
    ("delete_project_terminal", Decision::Gated),
    ("delete_standalone_terminal", Decision::Gated),
    ("reorder_terminals", Decision::Gated),
    ("apply_sidebar_order", Decision::Gated),
    ("add_terminal_row_tab", Decision::Gated),
    ("reorder_terminal_row_tabs", Decision::Gated),
    ("delete_terminal_row", Decision::Gated),
    ("patch_session", Decision::Gated),
    ("delete_session", Decision::Gated),
    ("reconnect_session", Decision::Gated),
    ("kill_session", Decision::Gated),
    ("recreate_working_copy", Decision::Gated),
    ("rerun_startup_command", Decision::Gated),
    ("stage", Decision::Gated),
    ("unstage", Decision::Gated),
    ("stage_files", Decision::Gated),
    ("unstage_files", Decision::Gated),
    ("discard", Decision::Gated),
    ("discard_plain_folder_entry", Decision::Gated),
    ("commit", Decision::Gated),
    ("push", Decision::Gated),
    ("pull", Decision::Gated),
    ("write_file", Decision::Gated),
    ("create_file", Decision::Gated),
    ("create_dir", Decision::Gated),
    ("rename_entry", Decision::Gated),
    ("delete_entry", Decision::Gated),
    ("upload_dropped_file", Decision::Gated),
    ("list_files", READ),
    ("list_tree", READ),
    ("read_file", READ),
    ("diff_contents", READ),
    ("entry_info", READ),
    ("writable", READ),
    ("refresh_changes", READ),
    ("resolve_pull_request_reference", READ),
    ("check_pull_request_clone_destination", READ),
    (
        "open_in_editor",
        Decision::Open("opens a file in an editor on the server's machine; writes nothing"),
    ),
    (
        "set_focused_tab_route",
        Decision::Open("which tab a device has on top, which selecting a tab sets"),
    ),
    (
        "conversation_report",
        Decision::Open(
            "the CLI running in the tab reports its own conversation, with its launch's secret; \
             no device sends it",
        ),
    ),
    ("create_session", NEW_ROW),
    ("create_project_terminal", NEW_ROW),
    ("create_standalone_terminal", NEW_ROW),
    ("reorder_agents", LIST_ORDER),
    ("reorder_projects", LIST_ORDER),
    ("place_terminal_in_list", LIST_ORDER),
    ("attach_pull_request", PULL_REQUESTS),
    ("detach_pull_request", PULL_REQUESTS),
    ("hide_pull_request", PULL_REQUESTS),
    ("show_pull_request", PULL_REQUESTS),
    ("set_pull_request_sort", PULL_REQUESTS),
    ("move_pull_request", PULL_REQUESTS),
    ("reorder_pull_requests", PULL_REQUESTS),
    ("refresh_pull_requests", PULL_REQUESTS),
    ("add_project", PROJECT),
    ("patch_project", PROJECT),
    ("set_project_env_var", PROJECT),
    ("remove_project_env_var", PROJECT),
    ("pull_project", Decision::Gated),
    ("checkout_default", Decision::Gated),
    ("change_base_branch", Decision::Gated),
    ("remove_project", Decision::Gated),
    ("delete_worktree", WORKTREE_MANAGER),
    ("delete_leftover_folder", WORKTREE_MANAGER),
    (
        "stop_programs_and_delete_worktree",
        Decision::GatedThrough(
            "each named program's row, by its process session: this file's \
             stopping_a_program_whose_terminal_another_device_drives_is_refused_and_signals_nothing, \
             and dux-core's stopping_a_program_in_a_row_another_device_drives_is_refused_unless_forced",
        ),
    ),
    (
        "keep_worktree_with_programs",
        Decision::Open("keeps a worktree no agent holds and stops nothing"),
    ),
    ("mkdir", Decision::Gated),
    ("save_providers", Decision::Gated),
    ("update_macros", CONFIG),
    ("set_macro", CONFIG),
    ("remove_macro", CONFIG),
    ("persist_global_env", CONFIG),
    ("set_global_env_var", CONFIG),
    ("remove_global_env_var", CONFIG),
    ("set_changes_pane", CONFIG),
    ("reload_config", CONFIG),
    ("write_raw_config", CONFIG),
    ("toggle_randomized_pet_name_default", CONFIG),
    ("toggle_pr_banner_position", CONFIG),
    ("set_agent_sort", CONFIG),
    ("toggle_github_integration", CONFIG),
    ("recheck_github", CONFIG),
    ("toggle_copy_on_select", CONFIG),
    ("toggle_always_show_tab_strip", CONFIG),
    ("toggle_hide_finished_pull_requests", CONFIG),
    ("set_instance_identity", CONFIG),
    ("set_settings", CONFIG),
    ("set_tailscale_mode", CONFIG),
    ("dismiss_first_load", CONFIG),
    ("dismiss_no_auth_warning", CONFIG),
    ("login", SIGN_IN),
    ("logout", SIGN_IN),
    ("cli_login", SIGN_IN),
    ("cli_logout", SIGN_IN),
    ("change_password", SIGN_IN),
    (
        "claim_hint",
        Decision::Open("it counts a showing of a teaching hint and changes no row"),
    ),
    (
        "reset_hints",
        Decision::Open("it forgets how often the teaching hints showed and changes no row"),
    ),
];

/// The handlers the server's sources register under `post`, `put`, `patch` or
/// `delete`, test modules left out.
fn changing_handlers() -> BTreeSet<String> {
    let mut handlers = BTreeSet::new();
    for text in server_sources() {
        for method in ["post(", "put(", "patch(", "delete("] {
            for (at, _) in text.match_indices(method) {
                // `.delete(` chained onto another method's `)` is a route;
                // on anything else it is some other method of that name.
                let before = &text[..at];
                let called_on_something = match before.strip_suffix('.') {
                    Some(receiver) => !receiver.trim_end().ends_with(')'),
                    None => before
                        .chars()
                        .next_back()
                        .is_some_and(|c| c == '_' || c.is_alphanumeric()),
                };
                let name: String = text[at + method.len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| *c == '_' || c.is_alphanumeric())
                    .collect();
                if !called_on_something && !name.is_empty() {
                    handlers.insert(name);
                }
            }
        }
    }
    handlers
}

/// The text of every source file of the server, each cut at its test module.
fn server_sources() -> Vec<String> {
    fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read the source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    files
        .iter()
        .map(|file| {
            let text = std::fs::read_to_string(file).expect("read a source file");
            // At the test module, not at the first test-only item: a file
            // may have one of those above its routes.
            text.split("#[cfg(test)]\nmod ")
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// What opening a WebSocket route can cause.
enum Opening {
    /// It starts a tab that is not running, so it is judged as a start of that
    /// tab: a socket from anybody but the driver starts nothing in a driven row.
    Starts,
    /// It starts nothing, for this reason. What it types and resizes is the
    /// ownership record's own business.
    Nothing(&'static str),
}

const A_TERMINAL_IS_RUNNING: Opening =
    Opening::Nothing("a terminal runs for as long as it exists, so there is none to start");

/// Every handler that upgrades to a WebSocket, with what opening it can cause.
/// A handler missing here fails `every_socket_route_has_a_decision`.
const SOCKETS: &[(&str, Opening)] = &[
    (
        "ws_events_upgrade",
        Opening::Nothing("the events stream, which carries no change"),
    ),
    ("ws_session_pty_upgrade", Opening::Starts),
    ("ws_tab_pty_upgrade", Opening::Starts),
    ("ws_terminal_pty_upgrade", A_TERMINAL_IS_RUNNING),
    ("ws_project_terminal_pty_upgrade", A_TERMINAL_IS_RUNNING),
    ("ws_standalone_terminal_pty_upgrade", A_TERMINAL_IS_RUNNING),
];

/// The functions in the server's sources that take a `WebSocketUpgrade`, test
/// modules left out.
fn socket_handlers() -> BTreeSet<String> {
    let mut handlers = BTreeSet::new();
    for text in server_sources() {
        // A handler takes the upgrade as its first parameter; a struct field
        // of that type is not one.
        for (at, _) in text.match_indices(": WebSocketUpgrade") {
            let Some(signature) = text[..at]
                .trim_end_matches(|c: char| c == '_' || c.is_alphanumeric())
                .trim_end()
                .strip_suffix('(')
            else {
                continue;
            };
            let name: String = signature
                .chars()
                .rev()
                .take_while(|c| *c == '_' || c.is_alphanumeric())
                .collect();
            handlers.insert(name.chars().rev().collect());
        }
    }
    handlers
}

/// Opening a socket is not a changing method, and it can still change a row:
/// each handler that upgrades to one says what opening it can cause.
#[test]
fn every_socket_route_has_a_decision() {
    let decided: BTreeSet<String> = SOCKETS
        .iter()
        .map(|(name, opening)| {
            if let Opening::Nothing(reason) = opening {
                assert!(!reason.is_empty(), "{name} starts nothing with no reason");
            }
            (*name).to_string()
        })
        .collect();
    assert_eq!(
        socket_handlers(),
        decided,
        "every handler that upgrades to a WebSocket is listed in SOCKETS, and nothing else is"
    );
}

/// The socket routes that start a stopped tab, by the path each is opened at
/// for agent `s1`'s first tab.
fn sockets_that_start() -> Vec<String> {
    SOCKETS
        .iter()
        .filter(|(_, opening)| matches!(opening, Opening::Starts))
        .map(|(name, _)| match *name {
            "ws_session_pty_upgrade" => "/ws/sessions/s1/pty".to_string(),
            "ws_tab_pty_upgrade" => "/ws/sessions/s1/tabs/s1-slot/pty".to_string(),
            other => panic!("{other} starts a tab and no test opens it; add its path here"),
        })
        .collect()
}

fn gated_handlers() -> BTreeSet<String> {
    DECISIONS
        .iter()
        .filter(|(_, decision)| matches!(decision, Decision::Gated))
        .map(|(name, _)| (*name).to_string())
        .collect()
}

/// A route that changes something is a place the row question can be left
/// out, so each one is decided by name: adding a route under a changing method
/// fails here until it is listed as gated or as open with its reason.
#[test]
fn every_changing_route_has_a_decision() {
    let decided: BTreeSet<String> = DECISIONS
        .iter()
        .map(|(name, decision)| {
            match decision {
                Decision::Open(reason) => {
                    assert!(!reason.is_empty(), "{name} is open with no reason");
                }
                Decision::GatedThrough(proof) => {
                    assert!(!proof.is_empty(), "{name} names no test that proves it");
                }
                Decision::Gated => {}
            }
            (*name).to_string()
        })
        .collect();
    assert_eq!(decided.len(), DECISIONS.len(), "a handler is listed twice");
    let registered = changing_handlers();
    let undecided: Vec<&String> = registered.difference(&decided).collect();
    assert!(
        undecided.is_empty(),
        "these handlers change something and nobody has said whether they change a row a \
         device may be driving; list each in DECISIONS: {undecided:?}"
    );
    let gone: Vec<&String> = decided.difference(&registered).collect();
    assert!(
        gone.is_empty(),
        "DECISIONS lists handlers no route has: {gone:?}"
    );
}

const AGENT: &str = "/api/v1/sessions/s1";

/// The terminals the walk has running beside agent `s1`.
struct Terminals {
    /// The agent's folder, which is also the project's checkout.
    folder: String,
    docked: String,
    docked_too: String,
    of_project: String,
    standalone: String,
    /// The row `of_project` is a tab of.
    project_row: String,
    /// The row `standalone` is a tab of.
    standalone_row: String,
}

/// One request to a gated handler.
struct Ask {
    handler: &'static str,
    method: Method,
    path: String,
    body: Option<serde_json::Value>,
}

fn ask(handler: &'static str, method: Method, path: String, body: serde_json::Value) -> Ask {
    Ask {
        handler,
        method,
        path,
        body: (!body.is_null()).then_some(body),
    }
}

fn post(handler: &'static str, path: String, body: serde_json::Value) -> Ask {
    ask(handler, Method::POST, path, body)
}

/// A whole sidebar order that swaps the agent's own terminals, so the row
/// guard judges it for that agent.
fn sidebar_order_request(terminals: &Terminals) -> Ask {
    let Terminals {
        docked,
        docked_too,
        of_project,
        standalone,
        ..
    } = terminals;
    let before = json!([docked, docked_too, of_project, standalone]);
    let order = json!([docked_too, docked, of_project, standalone]);
    post(
        "apply_sidebar_order",
        "/api/v1/sidebar/order".into(),
        json!({
            "expected_session_ids": ["s1"],
            "expected_terminal_ids": before,
            "expected_sort": "active",
            "session_ids": ["s1"],
            "terminal_ids": order,
            "placements": [],
            "sort": "manual",
        }),
    )
}

/// A whole sidebar order, read from the lists the server shows, that moves
/// only the row whose first tab is `terminal` to sit after `after_agent`.
async fn sidebar_order_placing(
    addr: SocketAddr,
    terminal: &str,
    after_agent: Option<&str>,
) -> serde_json::Value {
    let read = |path: &'static str| async move {
        reqwest::get(format!("http://{addr}{path}"))
            .await
            .expect("read a list")
            .json::<serde_json::Value>()
            .await
            .expect("a JSON answer")
    };
    let ids = |listed: &serde_json::Value| -> Vec<serde_json::Value> {
        listed
            .as_array()
            .expect("a list")
            .iter()
            .map(|item| item["id"].clone())
            .collect()
    };
    let sessions = ids(&read("/api/v1/sessions").await);
    let terminals = ids(&read("/api/v1/terminals").await);
    let sort = read("/api/v1/bootstrap").await["agent_sort"].clone();
    json!({
        "expected_session_ids": sessions,
        "expected_terminal_ids": terminals,
        "expected_sort": sort,
        "session_ids": sessions,
        "terminal_ids": terminals,
        "placements": [{ "terminal_id": terminal, "after_agent": after_agent }],
        "sort": "manual",
    })
}

fn requests_for_the_agent_and_its_parts(terminals: &Terminals) -> Vec<Ask> {
    let Terminals {
        docked,
        docked_too,
        of_project,
        standalone,
        ..
    } = terminals;
    let none = serde_json::Value::Null;
    let tab = format!("{AGENT}/tabs/s1-slot");
    let renew = format!("{tab}/new-conversation");
    let order = json!({ "terminal_ids": [docked_too, docked, of_project, standalone] });
    vec![
        post("create_tab", format!("{AGENT}/tabs"), none.clone()),
        post(
            "reorder_tabs",
            format!("{AGENT}/tabs/reorder"),
            json!({ "tab_ids": ["s1-slot"] }),
        ),
        ask("delete_tab", Method::DELETE, tab.clone(), none.clone()),
        ask(
            "retarget_tab",
            Method::PATCH,
            tab.clone(),
            json!({ "provider": "claude" }),
        ),
        post("start_tab", format!("{tab}/start"), none.clone()),
        post("stop_tab", format!("{tab}/stop"), none.clone()),
        post("new_conversation", renew, none.clone()),
        post("make_tab_first", format!("{tab}/make-first"), none.clone()),
        post(
            "create_terminal",
            format!("{AGENT}/terminals"),
            none.clone(),
        ),
        ask(
            "delete_terminal",
            Method::DELETE,
            format!("{AGENT}/terminals/{docked}"),
            none.clone(),
        ),
        ask(
            "delete_project_terminal",
            Method::DELETE,
            format!("/api/v1/projects/p1/terminals/{of_project}"),
            none.clone(),
        ),
        ask(
            "delete_standalone_terminal",
            Method::DELETE,
            format!("/api/v1/terminals/{standalone}"),
            none.clone(),
        ),
        post(
            "reorder_terminals",
            "/api/v1/terminals/reorder".into(),
            order,
        ),
        sidebar_order_request(terminals),
        ask(
            "patch_session",
            Method::PATCH,
            AGENT.into(),
            json!({ "title": "renamed" }),
        ),
        ask(
            "patch_session",
            Method::PATCH,
            AGENT.into(),
            json!({ "provider": "claude" }),
        ),
        ask(
            "patch_session",
            Method::PATCH,
            AGENT.into(),
            json!({ "auto_reopen": true }),
        ),
        ask("delete_session", Method::DELETE, AGENT.into(), none.clone()),
        ask(
            "delete_session",
            Method::DELETE,
            format!("{AGENT}?delete_folder=true"),
            none.clone(),
        ),
        post(
            "reconnect_session",
            format!("{AGENT}/reconnect"),
            none.clone(),
        ),
        post("kill_session", format!("{AGENT}/kill"), none.clone()),
        post(
            "recreate_working_copy",
            format!("{AGENT}/recreate-working-copy"),
            none.clone(),
        ),
        post(
            "rerun_startup_command",
            format!("{AGENT}/rerun-startup-command"),
            none,
        ),
    ]
}

/// Requests that name a project or standalone terminal row as a whole.
fn requests_for_the_terminal_rows(terminals: &Terminals) -> Vec<Ask> {
    let Terminals {
        standalone,
        project_row,
        standalone_row,
        ..
    } = terminals;
    let none = serde_json::Value::Null;
    vec![
        post(
            "add_terminal_row_tab",
            format!("/api/v1/terminal-rows/{project_row}/terminals"),
            none.clone(),
        ),
        post(
            "reorder_terminal_row_tabs",
            format!("/api/v1/terminal-rows/{standalone_row}/reorder"),
            json!({ "terminal_ids": [standalone] }),
        ),
        ask(
            "delete_terminal_row",
            Method::DELETE,
            format!("/api/v1/terminal-rows/{project_row}"),
            none.clone(),
        ),
    ]
}

/// Requests that name the project the agent is in: removing it ends the agent,
/// and its own git runs in the checkout the test agent has as its folder.
fn requests_for_the_project() -> Vec<Ask> {
    let none = serde_json::Value::Null;
    vec![
        ask(
            "remove_project",
            Method::DELETE,
            "/api/v1/projects/p1".into(),
            none.clone(),
        ),
        post(
            "pull_project",
            "/api/v1/projects/p1/pull".into(),
            none.clone(),
        ),
        post(
            "checkout_default",
            "/api/v1/projects/p1/checkout-default".into(),
            none,
        ),
        post(
            "change_base_branch",
            "/api/v1/projects/p1/base-branch".into(),
            json!({ "branch": "main" }),
        ),
    ]
}

/// A providers save that deletes `mytool`, which moves `s1`'s record of the
/// providers it has run.
async fn save_without_mytool(addr: SocketAddr) -> Ask {
    let (status, body) = send(addr, &Method::GET, "/api/v1/providers", None, As::Nobody).await;
    assert_eq!(status, 200, "{body}");
    let view: serde_json::Value = serde_json::from_str(&body).expect("the providers");
    let providers: Vec<serde_json::Value> = view["providers"]
        .as_array()
        .expect("a providers list")
        .iter()
        .filter(|provider| provider["name"] != "mytool")
        .map(|provider| json!({ "name": provider["name"], "settings": provider["settings"] }))
        .collect();
    assert!(
        providers.len() < view["providers"].as_array().map_or(0, Vec::len),
        "mytool is configured: {view}"
    );
    ask(
        "save_providers",
        Method::PUT,
        "/api/v1/providers".into(),
        json!({
            "providers": providers,
            "default_provider": view["default_provider"],
            "version": view["version"],
        }),
    )
}

fn requests_for_files(terminals: &Terminals) -> Vec<Ask> {
    let file = json!({ "path": "f.txt" });
    let files = json!({ "paths": ["f.txt"] });
    let new_file = json!({ "path": "new.txt" });
    let of_project = &terminals.of_project;
    let standalone = &terminals.standalone;
    vec![
        post("stage", format!("{AGENT}/git/stage"), file.clone()),
        post("unstage", format!("{AGENT}/git/unstage"), file.clone()),
        post(
            "stage_files",
            format!("{AGENT}/git/stage-files"),
            files.clone(),
        ),
        post("unstage_files", format!("{AGENT}/git/unstage-files"), files),
        post("discard", format!("{AGENT}/git/discard"), file.clone()),
        post(
            "discard_plain_folder_entry",
            format!("{AGENT}/changes/discard"),
            file.clone(),
        ),
        post(
            "commit",
            format!("{AGENT}/git/commit"),
            json!({ "message": "a commit" }),
        ),
        post("push", format!("{AGENT}/git/push"), json!({})),
        post("pull", format!("{AGENT}/git/pull"), json!({})),
        post(
            "write_file",
            format!("{AGENT}/files/write"),
            json!({ "path": "f.txt", "content": "three\n" }),
        ),
        post(
            "create_file",
            format!("{AGENT}/files/create-file"),
            new_file.clone(),
        ),
        post(
            "create_dir",
            format!("{AGENT}/files/create-dir"),
            json!({ "path": "new-dir" }),
        ),
        post(
            "rename_entry",
            format!("{AGENT}/files/rename"),
            json!({ "from": "f.txt", "to": "g.txt" }),
        ),
        post("delete_entry", format!("{AGENT}/files/delete"), file),
        // An editor rooted at a project or standalone terminal is that terminal's row.
        post(
            "create_file",
            format!("/api/v1/projects/p1/terminals/{of_project}/files/create-file"),
            new_file,
        ),
        post(
            "create_file",
            format!("/api/v1/terminals/{standalone}/files/create-file"),
            json!({ "path": "no-such-folder/new.txt" }),
        ),
        post(
            "upload_dropped_file",
            "/api/v1/file-drop?pty=s1&filename=dropped.txt".into(),
            json!("dropped"),
        ),
        post(
            "upload_dropped_file",
            "/api/v1/file-drop?pty=s1&filename=dropped.txt&dir=".into(),
            json!("dropped"),
        ),
        post(
            "mkdir",
            "/api/v1/browse/mkdir".into(),
            json!({ "parent": terminals.folder, "name": "made" }),
        ),
    ]
}

/// With one page driving the agent, a project terminal and a standalone
/// terminal, every gated route refuses a client with no connection and a
/// second page that only watches, naming the driver, and nothing is changed.
#[tokio::test]
async fn every_gated_route_refuses_whoever_does_not_drive_the_row() {
    let (addr, tmp) = boot().await;
    let docked = create_terminal(addr, "/api/v1/sessions/s1/terminals").await;
    let docked_too = create_terminal(addr, "/api/v1/sessions/s1/terminals").await;
    let (of_project, project_row) =
        create_terminal_as(addr, "/api/v1/projects/p1/terminals", As::Nobody).await;
    let (standalone, standalone_row) =
        create_terminal_as(addr, "/api/v1/terminals", As::Nobody).await;

    let mut driver = Page::open(addr, FIREFOX).await;
    for path in [
        "/ws/sessions/s1/pty".to_string(),
        format!("/ws/projects/p1/terminals/{of_project}/pty"),
        format!("/ws/terminals/{standalone}/pty"),
    ] {
        let socket = driver.show(addr, &path).await;
        driver.type_into(socket).await;
    }
    wait_until_driving(addr, &driver.events, 3).await;
    let mut watcher = Page::open(addr, SAFARI).await;
    watcher.show(addr, "/ws/sessions/s1/pty").await;

    let terminals = Terminals {
        folder: tmp.path().to_string_lossy().into_owned(),
        docked,
        docked_too,
        of_project,
        standalone,
        project_row: project_row.expect("a project terminal is a row"),
        standalone_row: standalone_row.expect("a standalone terminal is a row"),
    };
    let mut requests = requests_for_the_agent_and_its_parts(&terminals);
    requests.extend(requests_for_files(&terminals));
    requests.extend(requests_for_the_terminal_rows(&terminals));
    requests.extend(requests_for_the_project());
    requests.push(save_without_mytool(addr).await);

    let walked: BTreeSet<String> = requests
        .iter()
        .map(|request| request.handler.to_string())
        .collect();
    assert_eq!(
        walked,
        gated_handlers(),
        "every gated handler is sent a request here"
    );

    for Ask {
        handler,
        method,
        path,
        body,
    } in &requests
    {
        for (sender, who) in [
            (As::Nobody, "a client with no connection"),
            (As::Page(&watcher.id), "a page that only watches"),
        ] {
            let answer = send(addr, method, path, body.as_ref(), sender).await;
            assert_refused(&format!("{handler} ({method} {path}) from {who}"), &answer);
        }
    }

    // Going ahead over everybody gets a sidebar order past the driver, as for
    // every other gated change.
    let sidebar = requests
        .iter()
        .find(|request| request.handler == "apply_sidebar_order")
        .expect("the sidebar order is one of the gated requests");
    let forced = send(
        addr,
        &Method::POST,
        &format!("{}?force_connected=true", sidebar.path),
        sidebar.body.as_ref(),
        As::Nobody,
    )
    .await;
    assert_ne!(
        forced.0, 423,
        "force_connected must go ahead over the driver: {}",
        forced.1
    );

    let agent = AGENT;
    let root = tmp.path();
    assert_eq!(
        std::fs::read_to_string(root.join("f.txt")).expect("the file is still there"),
        "two\n"
    );
    for untouched in ["new.txt", "new-dir", "g.txt", ".dux-uploads", "made"] {
        assert!(!root.join(untouched).exists(), "{untouched} was made");
    }
    let (_, providers) = send(addr, &Method::GET, "/api/v1/providers", None, As::Nobody).await;
    assert!(
        providers.contains("\"mytool\""),
        "mytool is still there: {providers}"
    );
    let (status, body) = send(addr, &Method::GET, agent, None, As::Nobody).await;
    assert_eq!(status, 200, "reads stay open: {body}");
    let session: serde_json::Value = serde_json::from_str(&body).expect("the agent");
    assert_eq!(session["auto_reopen_enabled"], false, "{session}");
}

/// A device driving one tab of a terminal row drives the row: a tab added to
/// it, a tab nobody has opened, the row's order and the row itself are its
/// alone; taking over through any tab moves the whole row; and closing the
/// tab the row was opened with leaves the row driven by the same device.
#[tokio::test]
async fn one_device_drives_every_tab_of_a_terminal_row() {
    let (addr, _tmp) = boot().await;
    let (first, row) = create_terminal_as(addr, "/api/v1/projects/p1/terminals", As::Nobody).await;
    let row = row.expect("a project terminal is a row");
    let add = format!("/api/v1/terminal-rows/{row}/terminals");
    let (unopened, _) = create_terminal_as(addr, &add, As::Nobody).await;

    let mut firefox = Page::open(addr, FIREFOX).await;
    let socket = firefox
        .show(addr, &format!("/ws/projects/p1/terminals/{first}/pty"))
        .await;
    firefox.type_into(socket).await;
    wait_until_driving(addr, &firefox.events, 1).await;
    let firefox_page = firefox.id.clone();

    let close = |id: &str| format!("/api/v1/projects/p1/terminals/{id}");
    let reorder = format!("/api/v1/terminal-rows/{row}/reorder");
    let order = json!({ "terminal_ids": [unopened, first] });
    for (what, method, path, body) in [
        ("adding a tab", Method::POST, add.clone(), None),
        (
            "closing a tab nobody opened",
            Method::DELETE,
            close(&unopened),
            None,
        ),
        (
            "reordering the tabs",
            Method::POST,
            reorder.clone(),
            Some(&order),
        ),
        (
            "closing the row",
            Method::DELETE,
            format!("/api/v1/terminal-rows/{row}"),
            None,
        ),
    ] {
        let answer = send(addr, &method, &path, body, As::Nobody).await;
        assert_refused(&format!("{what} from a client with no connection"), &answer);
    }
    let (added, _) = create_terminal_as(addr, &add, As::Page(&firefox_page)).await;
    let (status, body) = send(
        addr,
        &Method::POST,
        &reorder,
        Some(&json!({
            "terminal_ids": [unopened, added, first]
        })),
        As::Page(&firefox_page),
    )
    .await;
    assert_eq!(status, 200, "the driver reorders its row: {body}");

    let mut safari = Page::open(addr, SAFARI).await;
    let watching = safari
        .show(addr, &format!("/ws/projects/p1/terminals/{added}/pty"))
        .await;
    safari.take_over(watching).await;
    wait_until_driving(addr, &safari.events, 1).await;
    let (status, body) = send(
        addr,
        &Method::DELETE,
        &close(&unopened),
        None,
        As::Page(&firefox_page),
    )
    .await;
    assert_eq!(status, 423, "the page that lost the row: {body}");
    assert!(body.contains("Safari on iOS"), "{body}");

    let safari_page = safari.id.clone();
    let (status, body) = send(
        addr,
        &Method::DELETE,
        &close(&first),
        None,
        As::Page(&safari_page),
    )
    .await;
    assert_eq!(status, 204, "the driver closes the row's first tab: {body}");
    let (status, body) = send(addr, &Method::POST, &add, None, As::Page(&firefox_page)).await;
    assert_eq!(
        status, 423,
        "the row is still driven without its first tab: {body}"
    );
    assert!(body.contains("Safari on iOS"), "{body}");

    let (status, body) = send(
        addr,
        &Method::DELETE,
        &format!("/api/v1/terminal-rows/{row}"),
        None,
        As::Forcing,
    )
    .await;
    assert_eq!(status, 204, "a forced close of the row: {body}");
}

/// Placing a driven terminal row in the sidebar changes no row, from the
/// browser's own request or as part of a whole sidebar order.
#[tokio::test]
async fn placing_a_driven_terminal_row_is_not_a_change_to_it() {
    let (addr, _tmp) = boot().await;
    let (first, _) = create_terminal_as(addr, "/api/v1/projects/p1/terminals", As::Nobody).await;
    let mut firefox = Page::open(addr, FIREFOX).await;
    let socket = firefox
        .show(addr, &format!("/ws/projects/p1/terminals/{first}/pty"))
        .await;
    firefox.type_into(socket).await;
    wait_until_driving(addr, &firefox.events, 1).await;
    let close = send(
        addr,
        &Method::DELETE,
        &format!("/api/v1/projects/p1/terminals/{first}"),
        None,
        As::Nobody,
    )
    .await;
    assert_refused("closing the driven row", &close);

    let place = json!({ "terminal_id": first, "after_agent": "s1" });
    let answer = send(
        addr,
        &Method::POST,
        "/api/v1/terminals/place",
        Some(&place),
        As::Nobody,
    )
    .await;
    assert_eq!(answer.0, 200, "the browser's placement: {}", answer.1);
    let order = sidebar_order_placing(addr, &first, None).await;
    let answer = send(
        addr,
        &Method::POST,
        "/api/v1/sidebar/order",
        Some(&order),
        As::Nobody,
    )
    .await;
    assert_eq!(answer.0, 200, "a sidebar order placing it: {}", answer.1);
}

/// A sidebar order the command read before the agent's terminals changed is
/// refused as a changed list, not as a driven agent.
#[tokio::test]
async fn a_stale_sidebar_order_is_refused_as_changed_over_a_driven_agent() {
    let (addr, _tmp) = boot().await;
    let docked = create_terminal(addr, "/api/v1/sessions/s1/terminals").await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let stale = json!({
        "expected_session_ids": ["s1"],
        "expected_terminal_ids": [],
        "expected_sort": "active",
        "session_ids": ["s1"],
        "terminal_ids": [],
        "placements": [],
        "sort": "manual",
    });
    let (status, body) = send(
        addr,
        &Method::POST,
        "/api/v1/sidebar/order?operation=1",
        Some(&stale),
        As::Nobody,
    )
    .await;
    assert_eq!(status, 409, "{docked}: {body}");
    assert!(body.contains("\"changed\""), "{body}");
}

/// The driver's own requests go through, one per way a change reaches the
/// engine, and so does a request that says to go ahead over everybody.
#[tokio::test]
async fn the_driver_and_a_forced_request_are_let_through() {
    let (addr, tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let agent = "/api/v1/sessions/s1";
    let reopen = |enabled: bool| Some(json!({ "auto_reopen": enabled }));
    // The page's events socket is away, as it is while it reconnects.
    drop(driver.events_socket.take());
    let as_driver = As::Page(&driver.id);

    // A wire command.
    let refused = send(
        addr,
        &Method::PATCH,
        agent,
        reopen(true).as_ref(),
        As::Nobody,
    )
    .await;
    assert_refused("a setting from a client with no connection", &refused);
    let (status, body) = send(
        addr,
        &Method::PATCH,
        agent,
        reopen(true).as_ref(),
        as_driver,
    )
    .await;
    assert_eq!(status, 200, "the driver's setting: {body}");
    let (status, body) = send(
        addr,
        &Method::PATCH,
        agent,
        reopen(false).as_ref(),
        As::Forcing,
    )
    .await;
    assert_eq!(status, 200, "a forced setting: {body}");

    // A request the engine answers outside the wire commands.
    let terminals = format!("{agent}/terminals");
    let (status, body) = send(addr, &Method::POST, &terminals, None, as_driver).await;
    assert_eq!(status, 201, "the driver's new terminal: {body}");
    let (status, body) = send(addr, &Method::POST, &terminals, None, As::Forcing).await;
    assert_eq!(status, 201, "a forced new terminal: {body}");

    // Changes the web layer makes itself: git, the editor, a dropped file.
    let stage = format!("{agent}/git/stage");
    let file = json!({ "path": "f.txt" });
    let (status, body) = send(addr, &Method::POST, &stage, Some(&file), as_driver).await;
    assert_eq!(status, 200, "the driver's stage: {body}");
    let unstage = format!("{agent}/git/unstage");
    let (status, body) = send(addr, &Method::POST, &unstage, Some(&file), As::Forcing).await;
    assert_eq!(status, 200, "a forced unstage: {body}");
    let create = format!("{agent}/files/create-file");
    let new_file = json!({ "path": "new.txt" });
    let (status, body) = send(addr, &Method::POST, &create, Some(&new_file), as_driver).await;
    assert_eq!(status, 200, "the driver's new file: {body}");
    assert!(tmp.path().join("new.txt").exists());
    let dropped = "/api/v1/file-drop?pty=s1&filename=dropped.txt";
    let (status, body) = send(addr, &Method::POST, dropped, Some(&json!("x")), as_driver).await;
    assert_eq!(status, 200, "the driver's dropped file: {body}");
}

/// The row is open to everybody until somebody drives it, passes to whoever
/// takes it over, and is open again once the driver's page has gone.
#[tokio::test]
async fn the_refusal_follows_who_drives_the_row() {
    let (addr, _tmp) = boot().await;
    let agent = "/api/v1/sessions/s1";
    let reopen = json!({ "auto_reopen": true });
    let ask = |sender| send(addr, &Method::PATCH, agent, Some(&reopen), sender);

    let (status, body) = ask(As::Nobody).await;
    assert_eq!(status, 200, "nobody drives a row nobody has opened: {body}");

    let mut first = Page::open(addr, FIREFOX).await;
    let mut second = Page::open(addr, SAFARI).await;
    let socket = first.show(addr, "/ws/sessions/s1/pty").await;
    first.type_into(socket).await;
    wait_until_driving(addr, &first.events, 1).await;
    let watching = second.show(addr, "/ws/sessions/s1/pty").await;
    let (first_page, second_page) = (first.id.clone(), second.id.clone());
    let second_events = second.events.clone();
    assert_refused(
        "the page that only watches",
        &ask(As::Page(&second_page)).await,
    );

    second.take_over(watching).await;
    wait_until_driving(addr, &second_events, 1).await;
    let (status, body) = ask(As::Page(&second_page)).await;
    assert_eq!(status, 200, "the driver right after taking over: {body}");
    let (status, body) = ask(As::Page(&first_page)).await;
    assert_eq!(status, 423, "the page that lost the row: {body}");
    assert!(body.contains("Safari on iOS"), "{body}");
    // An events id is told to nobody else but proves nothing about driving.
    let (status, body) = ask(As::Events(&second_events)).await;
    assert_eq!(status, 423, "the driver's events id with no page: {body}");

    drop(second);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let (status, body) = ask(As::Nobody).await;
        if status == 200 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the row is still driven after its driver's page closed: {status} {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The page driving an agent deletes it while a second page has the same
/// agent open under the take-over card: the second page can neither see nor
/// type into it, so the delete goes ahead without naming it, and the covered
/// page's socket ends with the agent.
#[tokio::test]
async fn the_driver_deletes_its_agent_over_a_page_showing_the_take_over_card() {
    let (addr, _tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let mut covered = Page::open(addr, SAFARI).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;
    let shown = covered.show(addr, "/ws/sessions/s1/pty").await;
    wait_until_driving(addr, &covered.events, 0).await;

    let response = reqwest::Client::new()
        .delete(format!("http://{addr}/api/v1/sessions/s1"))
        .header("x-dux-page", &driver.id)
        .header("x-connection-id", &driver.events)
        .send()
        .await
        .expect("send the delete");
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    assert_eq!(status, 204, "the driver's delete: {body}");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        match tokio::time::timeout(Duration::from_millis(200), covered.sockets[shown].next()).await
        {
            Ok(None | Some(Ok(Message::Close(_)) | Err(_))) => break,
            _ => assert!(
                tokio::time::Instant::now() < deadline,
                "the covered page's socket outlived the agent"
            ),
        }
    }
}

/// Send a beat on `socket` saying its page is looked at, and wait for the
/// answer, by which time the server has recorded it.
async fn look_at(socket: &mut ClientWs) {
    socket
        .send(Message::Text(r#"{"beat":1,"viewed":true}"#.into()))
        .await
        .expect("send the beat");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Text(text)))) =
            tokio::time::timeout(Duration::from_millis(200), socket.next()).await
            && serde_json::from_str::<serde_json::Value>(&text)
                .is_ok_and(|frame| frame["event"] == "beat")
        {
            return;
        }
    }
    panic!("the beat was never answered");
}

/// Wait until `check` answers true, polling for up to eight seconds.
async fn wait_for<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The connections listing's entry for `id`, or null.
async fn listed(addr: SocketAddr, id: &str) -> serde_json::Value {
    let listed: serde_json::Value =
        reqwest::get(format!("http://{addr}/api/v1/server/connections"))
            .await
            .expect("GET connections")
            .json()
            .await
            .expect("a JSON listing");
    listed
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

/// Whether anybody drives agent `s1`'s row: a write anybody may make there
/// is refused only then.
async fn s1_is_driven(addr: SocketAddr) -> bool {
    let (status, body) = writable_answer(addr, As::Nobody).await;
    match status {
        423 => true,
        204 => false,
        _ => panic!("the write check answered neither driven nor free: {status} {body}"),
    }
}

async fn delete_s1(addr: SocketAddr, sender: As<'_>) -> (u16, String) {
    send(addr, &Method::DELETE, AGENT, None, sender).await
}

/// Socket `index` of `page`, driving `s1` and looked at, is lost without a
/// close, and the server has seen it go and let go of the row: the page is in
/// the way of a change to the agent for the presence grace, listed as having
/// lost its connection.
async fn lose_while_driving(addr: SocketAddr, page: &mut Page, index: usize) {
    look_at(&mut page.sockets[index]).await;
    drop(page.sockets.remove(index));
    wait_for("the lost driver let go of the row", || async {
        !s1_is_driven(addr).await
    })
    .await;
    let (status, body) = delete_s1(addr, As::Nobody).await;
    assert_eq!(status, 409, "the lost driver is in the way: {body}");
    let refused: serde_json::Value = serde_json::from_str(&body).expect("a refusal");
    assert_eq!(
        refused["blockers"].as_array().map(Vec::len),
        Some(1),
        "{body}"
    );
    assert_eq!(refused["blockers"][0]["driving"], false, "{body}");
}

/// A driving phone drops off the network while looked at: its events socket
/// comes back succeeding the lost one, and its terminal socket comes back
/// unlinked, under an id of its own, and drives again. A laptop then takes
/// the agent over and deletes it: the phone is under the take-over card and
/// connected, so it is neither in the way nor listed as having lost its
/// connection.
#[tokio::test]
async fn a_lost_driver_back_under_an_unlinked_socket_is_not_in_the_way_once_taken_over() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let socket = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.type_into(socket).await;
    wait_until_driving(addr, &phone.events, 1).await;
    lose_while_driving(addr, &mut phone, socket).await;
    drop(phone.events_socket.take());
    let lost_events = phone.events.clone();
    wait_for("the phone's events socket is gone", || async {
        listed(addr, &lost_events).await.is_null()
    })
    .await;

    let (events, hello) = connect(
        addr,
        &format!("/ws/events?after={lost_events}"),
        phone.user_agent,
    )
    .await;
    phone.events = hello["id"].as_str().expect("an events id").to_string();
    phone.events_socket = Some(events);
    let socket = phone
        .show_before_its_events_id(addr, "/ws/sessions/s1/pty")
        .await;
    phone.type_into(socket).await;
    wait_for("the phone drives again", || s1_is_driven(addr)).await;

    let mut laptop = Page::open(addr, FIREFOX).await;
    let shown = laptop.show(addr, "/ws/sessions/s1/pty").await;
    laptop.take_over(shown).await;
    wait_until_driving(addr, &laptop.events, 1).await;
    let (status, body) = delete_s1(addr, As::Page(&laptop.id)).await;
    assert_eq!(
        status, 204,
        "the laptop's delete over the covered phone: {body}"
    );
}

/// A page whose terminal sockets never link to its events connection drives,
/// drops off the network while looked at, comes back under a new socket id and
/// drives again: its own delete is not held up by what it left behind.
#[tokio::test]
async fn a_lost_driver_back_driving_is_not_in_its_own_way() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let socket = phone
        .show_before_its_events_id(addr, "/ws/sessions/s1/pty")
        .await;
    phone.type_into(socket).await;
    wait_for("the phone drives", || s1_is_driven(addr)).await;
    lose_while_driving(addr, &mut phone, socket).await;

    let socket = phone
        .show_before_its_events_id(addr, "/ws/sessions/s1/pty")
        .await;
    phone.type_into(socket).await;
    wait_for("the phone drives again", || s1_is_driven(addr)).await;
    let (status, body) = delete_s1(addr, As::Page(&phone.id)).await;
    assert_eq!(status, 204, "the phone's own delete: {body}");
}

/// A driving phone drops off the network while looked at, and meanwhile a
/// laptop takes the agent over and lets go of it. The phone comes back and its
/// claim on the row is refused, because another device held the row since: it
/// shows the take-over card over a row nobody drives, and is in nobody's way.
#[tokio::test]
async fn a_lost_driver_back_under_the_card_over_a_free_row_is_not_in_the_way() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let (socket, hello) = connect(
        addr,
        &format!(
            "/ws/sessions/s1/pty?events={}&page={}",
            phone.events, phone.id
        ),
        phone.user_agent,
    )
    .await;
    let ghost = hello["id"].as_str().expect("a driver id").to_string();
    phone.sockets.push(socket);
    phone.type_into(0).await;
    wait_until_driving(addr, &phone.events, 1).await;
    lose_while_driving(addr, &mut phone, 0).await;

    let mut laptop = Page::open(addr, FIREFOX).await;
    let shown = laptop.show(addr, "/ws/sessions/s1/pty").await;
    laptop.take_over(shown).await;
    wait_until_driving(addr, &laptop.events, 1).await;
    drop(laptop);
    wait_for("the laptop let go of the row", || async {
        !s1_is_driven(addr).await
    })
    .await;

    let back = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.sockets[back]
        .send(Message::Text(
            format!(r#"{{"rows":30,"cols":100,"takeover":true,"expected_owner":"{ghost}"}}"#)
                .into(),
        ))
        .await
        .expect("send the returning claim");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !s1_is_driven(addr).await,
        "the returning claim is refused and the row stays free"
    );
    let (status, body) = delete_s1(addr, As::Nobody).await;
    assert_eq!(
        status, 204,
        "the phone under the card is in nobody's way: {body}"
    );
}

/// A driving phone drops off the network while looked at, and a laptop takes
/// the agent over. The phone comes back under the take-over card and drops
/// again, this time not driving: the laptop deletes the agent without the
/// phone in its way.
#[tokio::test]
async fn a_lost_driver_back_under_the_card_and_lost_again_is_not_in_the_way() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let socket = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.type_into(socket).await;
    wait_until_driving(addr, &phone.events, 1).await;
    lose_while_driving(addr, &mut phone, socket).await;

    let mut laptop = Page::open(addr, FIREFOX).await;
    let shown = laptop.show(addr, "/ws/sessions/s1/pty").await;
    laptop.take_over(shown).await;
    wait_until_driving(addr, &laptop.events, 1).await;

    let back = phone.show(addr, "/ws/sessions/s1/pty").await;
    look_at(&mut phone.sockets[back]).await;
    drop(phone.sockets.remove(back));
    let events = phone.events.clone();
    wait_for("the phone's socket is gone", || async {
        listed(addr, &events).await["attachments"]
            .as_array()
            .is_some_and(Vec::is_empty)
    })
    .await;

    let (status, body) = delete_s1(addr, As::Page(&laptop.id)).await;
    assert_eq!(
        status, 204,
        "the laptop's delete over the phone lost under the card: {body}"
    );
}

/// A driving phone drops off the network while looked at, and a laptop takes
/// the agent over. Were the phone to come back it would land under the
/// take-over card, so it is no longer in the way, and the laptop's delete goes
/// ahead.
#[tokio::test]
async fn a_lost_driver_is_not_in_the_way_of_the_device_that_took_the_row_over() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let socket = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.type_into(socket).await;
    wait_until_driving(addr, &phone.events, 1).await;
    lose_while_driving(addr, &mut phone, socket).await;

    let mut laptop = Page::open(addr, FIREFOX).await;
    let shown = laptop.show(addr, "/ws/sessions/s1/pty").await;
    laptop.take_over(shown).await;
    wait_until_driving(addr, &laptop.events, 1).await;
    let (status, body) = delete_s1(addr, As::Page(&laptop.id)).await;
    assert_eq!(status, 204, "the laptop's delete: {body}");
}

/// A provider that prints without pause, so a dropped terminal socket always
/// has output on its way.
const PRINTING_PROVIDER: &str = "while :; do echo dux-test-output; done";

/// A driving phone drops off the network while looked at and while its agent
/// prints, with output it never read still on its way: the server notices a
/// failed send of output before, or instead of, the broken read, and the phone
/// is in the way of a delete for the presence grace all the same, from the
/// command line and from a laptop alike, named in the refusal.
#[tokio::test]
async fn a_driver_lost_while_its_agent_prints_is_in_the_way() {
    let (addr, _tmp) = boot_with(("sh", &["-c", PRINTING_PROVIDER]), ("cat", &[])).await;
    let mut phone = Page::open(addr, SAFARI).await;
    let socket = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.type_into(socket).await;
    wait_until_driving(addr, &phone.events, 1).await;
    lose_while_driving(addr, &mut phone, socket).await;

    let laptop = Page::open(addr, FIREFOX).await;
    let (status, body) = delete_s1(addr, As::Page(&laptop.id)).await;
    assert_eq!(status, 409, "the laptop's delete: {body}");
    assert!(body.contains("Safari on iOS"), "names the phone: {body}");
}

/// A driving phone changes network: its new socket drives through the seat
/// the old one still holds, and the old one is lost only after that, so the
/// phone is connected and was never without a socket. A laptop then takes the
/// agent over: the phone is under the take-over card, not lost, and the
/// laptop's delete goes ahead.
#[tokio::test]
async fn a_page_back_before_its_old_socket_is_lost_is_not_in_the_way_once_taken_over() {
    let (addr, _tmp) = boot().await;
    let mut phone = Page::open(addr, SAFARI).await;
    let old = phone.show(addr, "/ws/sessions/s1/pty").await;
    phone.type_into(old).await;
    wait_until_driving(addr, &phone.events, 1).await;
    look_at(&mut phone.sockets[old]).await;
    phone.show(addr, "/ws/sessions/s1/pty").await;
    wait_until_driving(addr, &phone.events, 2).await;
    drop(phone.sockets.remove(old));
    wait_until_driving(addr, &phone.events, 1).await;

    let mut laptop = Page::open(addr, FIREFOX).await;
    let shown = laptop.show(addr, "/ws/sessions/s1/pty").await;
    laptop.take_over(shown).await;
    wait_until_driving(addr, &laptop.events, 1).await;
    let (status, body) = delete_s1(addr, As::Page(&laptop.id)).await;
    assert_eq!(
        status, 204,
        "the laptop's delete over the phone under the card: {body}"
    );
}

/// Whether a write under the agent's editor root would be let through.
async fn writable(addr: SocketAddr, sender: As<'_>) -> u16 {
    writable_answer(addr, sender).await.0
}

/// [`writable`], with the answer's body.
async fn writable_answer(addr: SocketAddr, sender: As<'_>) -> (u16, String) {
    let path = "/api/v1/sessions/s1/files/writable";
    send(addr, &Method::POST, path, None, sender).await
}

/// A page whose terminal socket opened before its events socket said its id
/// drives all the same: every way a change reaches the engine goes through for
/// it, and for an editor tab that names it beside a page of its own.
#[tokio::test]
async fn the_driving_page_needs_no_events_connection() {
    let (addr, tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver
        .show_before_its_events_id(addr, "/ws/sessions/s1/pty")
        .await;
    driver.type_into(socket).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while writable(addr, As::Nobody).await != 423 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the row was never driven"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(writable(addr, As::Page(&driver.id)).await, 204);
    assert_eq!(writable(addr, As::Page(&mint_page_id())).await, 423);

    let agent = "/api/v1/sessions/s1";
    let file = json!({ "path": "f.txt" });
    let editor_tab = format!("{},{}", mint_page_id(), driver.id);
    for (what, sender) in [
        ("the driver", As::Page(&driver.id)),
        ("an editor tab the driver opened", As::Page(&editor_tab)),
    ] {
        let reopen = json!({ "auto_reopen": true });
        let (status, body) = send(addr, &Method::PATCH, agent, Some(&reopen), sender).await;
        assert_eq!(status, 200, "a setting from {what}: {body}");
        let terminals = format!("{agent}/terminals");
        let (status, body) = send(addr, &Method::POST, &terminals, None, sender).await;
        assert_eq!(status, 201, "a new terminal from {what}: {body}");
        let stage = format!("{agent}/git/stage");
        let (status, body) = send(addr, &Method::POST, &stage, Some(&file), sender).await;
        assert_eq!(status, 200, "a stage from {what}: {body}");
        let write = format!("{agent}/files/write");
        let text = json!({ "path": "f.txt", "content": "three\n" });
        let (status, body) = send(addr, &Method::POST, &write, Some(&text), sender).await;
        assert_eq!(status, 200, "an editor save from {what}: {body}");
        let dropped = "/api/v1/file-drop?pty=s1&filename=dropped.txt";
        let (status, body) = send(addr, &Method::POST, dropped, Some(&json!("x")), sender).await;
        assert_eq!(status, 200, "a dropped file from {what}: {body}");
    }
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("f.txt")).expect("the saved file"),
        "three\n"
    );
}

/// Whether the terminal socket at `path` sends its `connected` frame, or is
/// closed without one.
async fn attaches(addr: SocketAddr, path: &str, user_agent: &str) -> bool {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("build the websocket request");
    request.headers_mut().insert(
        "user-agent",
        user_agent.parse().expect("a valid user agent header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("open the websocket");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), ws.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if serde_json::from_str::<serde_json::Value>(&text)
                    .is_ok_and(|frame| frame["event"] == "connected")
                {
                    return true;
                }
            }
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => return false,
            Ok(Some(Ok(_))) | Err(_) => {}
        }
    }
    panic!("{path} neither attached nor closed");
}

async fn agent_is_running(addr: SocketAddr) -> bool {
    let (_, body) = send(addr, &Method::GET, AGENT, None, As::Nobody).await;
    let agent: serde_json::Value = serde_json::from_str(&body).expect("the agent");
    agent["tabs"][0]["has_live_process"] == true
}

/// Opening a terminal socket on a stopped agent starts it, so a socket from
/// anybody but the driver starts nothing while another device drives the row
/// through the agent's terminal; the driver's own socket starts it as before.
#[tokio::test]
async fn a_socket_starts_nothing_in_a_row_another_device_drives() {
    let (addr, _tmp) = boot().await;
    let docked = create_terminal(addr, "/api/v1/sessions/s1/terminals").await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver
        .show(addr, &format!("/ws/sessions/s1/terminals/{docked}/pty"))
        .await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let watcher = mint_page_id();
    let unnamed = sockets_that_start();
    let named = unnamed.iter().map(|path| format!("{path}?page={watcher}"));
    for path in unnamed.iter().cloned().chain(named) {
        assert!(
            !attaches(addr, &path, SAFARI).await,
            "{path} attached to a stopped agent another device drives"
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !agent_is_running(addr).await,
        "a socket from a device that does not drive the row started the agent"
    );
    // A terminal that is running is still watched by anybody.
    assert!(
        attaches(
            addr,
            &format!("/ws/sessions/s1/terminals/{docked}/pty?page={watcher}"),
            SAFARI
        )
        .await
    );

    driver.show(addr, "/ws/sessions/s1/pty").await;
    assert!(
        agent_is_running(addr).await,
        "the driver's socket starts it"
    );
    assert!(
        attaches(addr, &format!("/ws/sessions/s1/pty?page={watcher}"), SAFARI).await,
        "anybody watches an agent that is running"
    );
}

/// Removing a project ends every agent in it, so it is refused while another
/// device drives one of them, a list of accepted blockers included. Once the
/// driver drops off the network while looked at, the removal is refused
/// naming it alone, not the page under the take-over card, and a dialog that
/// sends back the keys of who it showed goes ahead over exactly them.
#[tokio::test]
async fn removing_a_project_is_judged_for_every_agent_it_ends() {
    let (addr, _tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;
    let mut watcher = Page::open(addr, SAFARI).await;
    watcher.show(addr, "/ws/sessions/s1/pty").await;

    let project = "/api/v1/projects/p1";
    for path in [
        project.to_string(),
        format!("{project}?delete_worktrees=true"),
        format!("{project}?force_connected=0123456789abcdef"),
    ] {
        for sender in [As::Nobody, As::Page(&watcher.id)] {
            let answer = send(addr, &Method::DELETE, &path, None, sender).await;
            assert_refused(&format!("DELETE {path}"), &answer);
            assert!(answer.1.contains("feat"), "names the agent: {}", answer.1);
        }
    }
    let (status, _) = send(addr, &Method::GET, AGENT, None, As::Nobody).await;
    assert_eq!(status, 200, "the driven agent is still there");

    lose_while_driving(addr, &mut driver, socket).await;
    let (status, body) = send(addr, &Method::DELETE, project, None, As::Nobody).await;
    assert_eq!(status, 409, "{body}");
    let attached: serde_json::Value = serde_json::from_str(&body).expect("the blockers");
    let keys: Vec<&str> = attached["blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|blocker| blocker["key"].as_str())
        .collect();
    assert_eq!(keys.len(), 1, "the lost driver alone: {body}");
    let over_them = format!("{project}?force_connected={}", keys.join(","));
    let (status, body) = send(addr, &Method::DELETE, &over_them, None, As::Nobody).await;
    assert_eq!(status, 204, "over exactly who was shown: {body}");
}

/// The driver removes the project over a page that has its agent open under
/// the take-over card, and its own terminal socket is not in its way even
/// though the request names the page alone and no events connection.
#[tokio::test]
async fn the_driver_removes_its_project_over_a_page_under_the_card() {
    let (addr, _tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;
    let mut watcher = Page::open(addr, SAFARI).await;
    watcher.show(addr, "/ws/sessions/s1/pty").await;

    let project = "/api/v1/projects/p1";
    let (status, body) = send(addr, &Method::DELETE, project, None, As::Page(&driver.id)).await;
    assert_eq!(status, 204, "the driver over whoever has it open: {body}");
}

/// A blanket go-ahead removes a project over the device driving its agent.
#[tokio::test]
async fn a_blanket_go_ahead_removes_a_project_over_a_driver() {
    let (addr, _tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;
    let (status, body) = send(
        addr,
        &Method::DELETE,
        "/api/v1/projects/p1",
        None,
        As::Forcing,
    )
    .await;
    assert_eq!(status, 204, "{body}");
}

/// Writes that name no part of agent `s1` and land in its folder: through the
/// editor of a project terminal rooted there (`files`), a drop on that
/// terminal, the folder browser by the folder's own path and through a link
/// to it, and the project's own git.
fn writes_through_other_roots(
    files: &str,
    of_project: &str,
    folder: &str,
    through_link: &str,
) -> Vec<(&'static str, String, serde_json::Value)> {
    let write = json!({ "path": "f.txt", "content": "three\n" });
    let drop_in_shell = format!("/api/v1/file-drop?pty={of_project}&filename=dropped.txt");
    vec![
        ("write", format!("{files}/write"), write),
        (
            "create",
            format!("{files}/create-file"),
            json!({ "path": "new.txt" }),
        ),
        (
            "mkdir",
            format!("{files}/create-dir"),
            json!({ "path": "new-dir" }),
        ),
        (
            "rename",
            format!("{files}/rename"),
            json!({ "from": "f.txt", "to": "g.txt" }),
        ),
        (
            "delete",
            format!("{files}/delete"),
            json!({ "path": "f.txt" }),
        ),
        ("a drop on the terminal", drop_in_shell, json!("dropped")),
        (
            "the folder browser",
            "/api/v1/browse/mkdir".to_string(),
            json!({ "parent": folder, "name": "made" }),
        ),
        (
            "the folder browser through a link",
            "/api/v1/browse/mkdir".to_string(),
            json!({ "parent": through_link, "name": "made" }),
        ),
        (
            "the project's pull",
            "/api/v1/projects/p1/pull".to_string(),
            serde_json::Value::Null,
        ),
        (
            "the project's checkout",
            "/api/v1/projects/p1/checkout-default".to_string(),
            serde_json::Value::Null,
        ),
        (
            "the project's base branch",
            "/api/v1/projects/p1/base-branch".to_string(),
            json!({ "branch": "main" }),
        ),
    ]
}

/// A path removed when this drops, so a test's symlink goes whether the test
/// passes or fails.
struct RemovedOnDrop(std::path::PathBuf);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A write is judged by where it lands: through a project terminal's editor,
/// the folder browser or the project's own git, it is refused when it lands in
/// the working copy of an agent another device drives, and goes through for
/// the driver and while nobody drives.
#[tokio::test]
async fn a_write_through_another_root_is_judged_by_where_it_lands() {
    let (addr, tmp) = boot().await;
    let of_project = create_terminal(addr, "/api/v1/projects/p1/terminals").await;
    let files = format!("/api/v1/projects/p1/terminals/{of_project}/files");
    let write = |content: &str| json!({ "path": "f.txt", "content": content });

    let (status, body) = send(
        addr,
        &Method::POST,
        &format!("{files}/write"),
        Some(&write("open\n")),
        As::Nobody,
    )
    .await;
    assert_eq!(status, 200, "nobody drives the agent yet: {body}");

    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let folder = tmp.path().to_string_lossy().into_owned();
    let linked = RemovedOnDrop(tmp.path().with_extension("link"));
    std::os::unix::fs::symlink(tmp.path(), &linked.0).expect("link to the working copy");
    let through_link = linked.0.to_string_lossy().into_owned();
    let requests = writes_through_other_roots(&files, &of_project, &folder, &through_link);
    for (what, path, body) in &requests {
        let body = (!body.is_null()).then_some(body);
        let answer = send(addr, &Method::POST, path, body, As::Nobody).await;
        assert_refused(what, &answer);
        assert!(
            answer.1.contains("feat"),
            "{what} names the agent: {}",
            answer.1
        );
    }
    let root = tmp.path();
    assert_eq!(
        std::fs::read_to_string(root.join("f.txt")).expect("the file is still there"),
        "open\n"
    );
    for untouched in ["new.txt", "new-dir", "g.txt", "made", "dropped.txt"] {
        assert!(!root.join(untouched).exists(), "{untouched} was made");
    }

    let (status, body) = send(
        addr,
        &Method::POST,
        &format!("{files}/write"),
        Some(&write("driver\n")),
        As::Page(&driver.id),
    )
    .await;
    assert_eq!(
        status, 200,
        "the driver through the project terminal: {body}"
    );
    // A folder outside every driven working copy is nobody's.
    let elsewhere = dux_core::test_scratch::ScratchDir::new();
    let (status, body) = send(
        addr,
        &Method::POST,
        "/api/v1/browse/mkdir",
        Some(&json!({ "parent": elsewhere.path().to_string_lossy(), "name": "made" })),
        As::Nobody,
    )
    .await;
    assert_eq!(status, 200, "a folder in no driven working copy: {body}");
}

/// What every terminal of these tests runs: a shell that numbers itself by the
/// marks earlier ones left in the project's folder, leaves `tab-N`, and exits
/// once `stop-N` appears there.
const NUMBERED_SHELL: &str =
    r#"n=$(ls | grep -c '^tab-'); touch "tab-$n"; while [ ! -e "stop-$n" ]; do sleep 0.05; done"#;

/// The browsers `GET /api/v1/terminals` counts on terminal `id`.
async fn browsers_on(addr: SocketAddr, id: &str) -> serde_json::Value {
    let listed: serde_json::Value = reqwest::get(format!("http://{addr}/api/v1/terminals"))
        .await
        .expect("GET terminals")
        .json()
        .await
        .expect("a JSON listing");
    listed
        .as_array()
        .and_then(|terminals| terminals.iter().find(|terminal| terminal["id"] == id))
        .map_or(serde_json::Value::Null, |terminal| {
            terminal["remote_viewers"].clone()
        })
}

/// A browser driving a project terminal row through its first tab counts on
/// every tab of the row. It drops off the network while looked at, and then
/// the first tab's shell exits by itself: the browser still counts on the tab
/// left, and closing that tab or the whole row without forcing is refused for
/// the presence grace, as it would be for an agent; nothing closes.
#[tokio::test]
async fn a_lost_driver_of_a_terminal_row_stays_in_the_way_after_its_tab_exits() {
    let (addr, tmp) = boot_with_terminal("sh", &["-c", NUMBERED_SHELL]).await;
    let (first, row) = create_terminal_as(addr, "/api/v1/projects/p1/terminals", As::Nobody).await;
    let row = row.expect("a project terminal is a row");
    wait_for("the first tab's shell started", || async {
        tmp.path().join("tab-0").exists()
    })
    .await;
    let (second, _) = create_terminal_as(
        addr,
        &format!("/api/v1/terminal-rows/{row}/terminals"),
        As::Nobody,
    )
    .await;

    let mut firefox = Page::open(addr, FIREFOX).await;
    let socket = firefox
        .show(addr, &format!("/ws/projects/p1/terminals/{first}/pty"))
        .await;
    firefox.type_into(socket).await;
    wait_until_driving(addr, &firefox.events, 1).await;
    assert_eq!(
        browsers_on(addr, &second).await,
        1,
        "the browser with the row open counts on its other tab"
    );

    look_at(&mut firefox.sockets[socket]).await;
    drop(firefox.sockets.remove(socket));
    let reorder = format!("/api/v1/terminal-rows/{row}/reorder");
    let order = json!({ "terminal_ids": [first, second] });
    wait_for("the lost driver let go of the row", || async {
        send(addr, &Method::POST, &reorder, Some(&order), As::Nobody)
            .await
            .0
            == 200
    })
    .await;
    std::fs::write(tmp.path().join("stop-0"), "").expect("stop the first tab's shell");
    wait_for("the first tab's shell exited", || async {
        browsers_on(addr, &first).await.is_null()
    })
    .await;

    assert_eq!(
        browsers_on(addr, &second).await,
        1,
        "the lost driver still counts on the row"
    );
    for (what, path) in [
        (
            "closing the tab left",
            format!("/api/v1/projects/p1/terminals/{second}"),
        ),
        ("closing the row", format!("/api/v1/terminal-rows/{row}")),
    ] {
        let (status, body) = send(addr, &Method::DELETE, &path, None, As::Nobody).await;
        assert_eq!(status, 409, "{what} over the lost driver: {body}");
        let refused: serde_json::Value = serde_json::from_str(&body).expect("a refusal");
        assert_eq!(
            refused["blockers"][0]["target"]["id"], first,
            "{what} names the tab the lost driver was on: {body}"
        );
    }
    assert_eq!(browsers_on(addr, &second).await, 1, "nothing closed");
}

/// A driving page is reloaded while looked at: as the page goes, it closes its
/// terminal socket and its events socket, in either order, and the reloaded
/// page comes back under a new page id with the agent open. Its delete is not
/// held up by the page it was before the reload.
#[tokio::test]
async fn a_reloaded_page_is_not_in_its_own_way() {
    for events_first in [false, true] {
        let (addr, _tmp) = boot().await;
        let mut before = Page::open(addr, FIREFOX).await;
        let socket = before.show(addr, "/ws/sessions/s1/pty").await;
        before.type_into(socket).await;
        wait_until_driving(addr, &before.events, 1).await;
        look_at(&mut before.sockets[socket]).await;
        let mut terminal = before.sockets.remove(socket);
        let mut events = before.events_socket.take().expect("an events socket");
        // A page going away sends its close frames and does not wait for the
        // server's answers.
        let close = Message::Close(None);
        if events_first {
            events
                .send(close.clone())
                .await
                .expect("close the events socket");
        }
        terminal
            .send(close.clone())
            .await
            .expect("close the terminal socket");
        if !events_first {
            events.send(close).await.expect("close the events socket");
        }
        drop((terminal, events));
        wait_for("the page before the reload let go of the row", || async {
            !s1_is_driven(addr).await
        })
        .await;

        let mut reloaded = Page::open(addr, FIREFOX).await;
        reloaded.show(addr, "/ws/sessions/s1/pty").await;
        let (status, body) = delete_s1(addr, As::Page(&reloaded.id)).await;
        assert_eq!(
            status, 204,
            "the reloaded page's delete (events socket closed first: {events_first}): {body}"
        );
    }
}

/// Agent `id` of project `p1` on `branch`, working in `folder`.
fn managed_agent(
    id: &str,
    branch: &str,
    folder: &std::path::Path,
) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: None,
        started_providers: Vec::new(),
        desired_running: true,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: branch.to_string(),
            initial_branch: branch.to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: folder.to_string_lossy().into_owned(),
        }),
    }
}

/// A server with project `p1`, whose checkout is agent `s1`'s folder and has a
/// startup command, and agent `s2` in a real worktree of it; `s2`'s folder is
/// handed back.
async fn boot_for_the_repair_commands() -> (
    SocketAddr,
    dux_core::test_scratch::ScratchDir,
    std::path::PathBuf,
) {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&root)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(root.join("f.txt"), "one\n").expect("write the file");
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
    let worktree = root.join("worktrees").join("p1").join("feat2");
    std::fs::create_dir_all(worktree.parent().expect("a parent")).expect("make the parent");
    dux_core::git::add_worktree_new_branch_at(&root, &worktree, "feat2", Some("main"))
        .expect("s2's working copy");

    let paths = paths_in(&root);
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
                startup_command: Some("true".to_string()),
                env: BTreeMap::new(),
            })
            .expect("save the test project");
        for (id, branch, folder) in [("s1", "main", &root), ("s2", "feat2", &worktree)] {
            store
                .create_session(&managed_agent(id, branch, folder))
                .expect("save the test agent");
        }
    }
    let mut engine = bootstrap_engine(&paths).expect("bootstrap the test engine");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a loopback port");
    let addr = listener.local_addr().expect("read the bound address");
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve the test router");
    });
    (addr, tmp, worktree)
}

/// `dux projects set-base`, `dux agents recreate` and `dux agents startup
/// rerun`, sent by the command line's own client: refused in the server's
/// sentence while a page drives the agents they change, and made when told to
/// go ahead.
#[tokio::test]
async fn the_repair_commands_are_refused_over_a_driver_and_made_when_told_to_go_ahead() {
    use dux_core::client::connect::{Target, connect};
    use dux_core::client::workspace::{
        IfAttached, RestartTabs, agents_recreate, agents_startup_rerun, perform, projects_set_base,
    };

    let (addr, tmp, gone) = boot_for_the_repair_commands().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    for agent in ["s1", "s2"] {
        let socket = driver
            .show(addr, &format!("/ws/sessions/{agent}/pty"))
            .await;
        driver.type_into(socket).await;
    }
    wait_until_driving(addr, &driver.events, 2).await;
    std::fs::remove_dir_all(&gone).expect("remove s2's working copy");

    let lock = tmp.path().join("cli").join("dux.lock");
    let target = Target::Remote {
        name: "here".to_string(),
        remote: dux_core::client::remotes::Remote {
            url: format!("http://{addr}"),
            insecure: false,
            token: None,
            instance: None,
        },
    };
    let (refused, made) = tokio::task::spawn_blocking(move || {
        let client = connect(&target, &lock).expect("reach the dux");
        let wait = Some(Duration::from_secs(30));
        let run = |if_attached| {
            [
                projects_set_base(&client, "p1", "main", if_attached)
                    .and_then(|planned| perform(&client, &planned, wait)),
                agents_recreate(&client, "s2", RestartTabs::Leave, if_attached)
                    .and_then(|planned| perform(&client, &planned, wait)),
                agents_startup_rerun(&client, "s1", if_attached)
                    .and_then(|planned| perform(&client, &planned, wait)),
            ]
        };
        (run(IfAttached::Refuse), run(IfAttached::GoAhead))
    })
    .await
    .expect("the commands ran");

    let commands = [
        "projects set-base",
        "agents recreate",
        "agents startup rerun",
    ];
    for (command, answer) in commands.iter().zip(&refused) {
        let error = answer
            .as_ref()
            .expect_err(&format!("{command} is refused over the driver"));
        assert_eq!(
            error.exit,
            dux_core::client::Exit::Refused,
            "{command}: {}",
            error.message
        );
        assert!(
            error.message.contains("Firefox on Linux")
                && error.message.contains("did not make the change"),
            "{command} says who drives it: {}",
            error.message
        );
    }
    for (command, answer) in commands.iter().zip(&made) {
        assert!(answer.is_ok(), "{command} goes ahead: {answer:?}");
    }
    assert!(gone.join("f.txt").exists(), "s2's working copy is back");
}

/// A tab's provider change refused because another device drives the row
/// does not blame the provider it named.
#[tokio::test]
async fn a_provider_change_over_a_driver_does_not_blame_the_provider() {
    let (addr, _tmp) = boot().await;
    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver.show(addr, "/ws/sessions/s1/pty").await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let response = reqwest::Client::new()
        .patch(format!("http://{addr}/api/v1/sessions/s1/tabs/s1-slot"))
        .json(&json!({ "provider": "claude" }))
        .send()
        .await
        .expect("send the request");
    assert_eq!(response.status(), 423);
    assert_eq!(
        response.headers().get("x-dux-field"),
        None,
        "the provider is not what was refused"
    );
}

/// Editor delete and rename judge a symbolic link at its own path as written:
/// a link that only points at a folder another device drives can be removed or
/// renamed, while a link that is or sits inside such a folder cannot.
#[tokio::test]
async fn editor_delete_and_rename_judge_a_link_at_its_own_path() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let driven = root.join("driven");
    let outside = root.join("outside");
    let agent_link_target = root.join("agent-link-target");
    let agent_link = root.join("agent-link");
    std::fs::create_dir_all(&driven).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&agent_link_target).unwrap();
    std::fs::write(driven.join("keep.txt"), "keep\n").unwrap();
    std::os::unix::fs::symlink(&driven, root.join("link-to-driven")).unwrap();
    std::os::unix::fs::symlink(&driven, root.join("link-to-driven-2")).unwrap();
    std::os::unix::fs::symlink(&outside, driven.join("inner-link")).unwrap();
    std::os::unix::fs::symlink(&agent_link_target, &agent_link).unwrap();

    let paths = paths_in(&root);
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::new(),
            })
            .expect("save project");
        store
            .create_session(&managed_agent("s1", "feat", &driven))
            .expect("save s1");
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s_link".to_string(),
                slot_tab_id: "s_link-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some("linked-agent".to_string()),
                started_providers: Vec::new(),
                desired_running: true,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(
                        agent_link.to_string_lossy().into_owned(),
                    ),
                ),
            })
            .expect("save s_link");
    }

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });

    let mut owner_page = Page::open(addr, FIREFOX).await;
    for agent in ["s1", "s_link"] {
        let socket = owner_page
            .show(addr, &format!("/ws/sessions/{agent}/pty"))
            .await;
        owner_page.type_into(socket).await;
    }
    wait_until_driving(addr, &owner_page.events, 2).await;

    let tid = create_terminal(addr, "/api/v1/projects/p1/terminals").await;
    let files = format!("/api/v1/projects/p1/terminals/{tid}/files");
    assert_editor_link_landing_checks(addr, &files, &root, &driven, &agent_link).await;
}

async fn assert_editor_link_landing_checks(
    addr: SocketAddr,
    files: &str,
    root: &std::path::Path,
    driven: &std::path::Path,
    agent_link: &std::path::Path,
) {
    // 1. Deleting a link that only points at the driven folder succeeds and leaves the target intact.
    let (status, body) = send(
        addr,
        &Method::POST,
        &format!("{files}/delete"),
        Some(&json!({ "path": "link-to-driven" })),
        As::Nobody,
    )
    .await;
    assert_eq!(status, 200, "delete link pointing at driven folder: {body}");
    assert!(std::fs::symlink_metadata(root.join("link-to-driven")).is_err());
    assert!(driven.join("keep.txt").exists());

    // 2. Renaming a link that only points at the driven folder succeeds and leaves the target intact.
    let (status, body) = send(
        addr,
        &Method::POST,
        &format!("{files}/rename"),
        Some(&json!({ "from": "link-to-driven-2", "to": "link-renamed" })),
        As::Nobody,
    )
    .await;
    assert_eq!(status, 200, "rename link pointing at driven folder: {body}");
    assert!(std::fs::symlink_metadata(root.join("link-to-driven-2")).is_err());
    assert!(std::fs::symlink_metadata(root.join("link-renamed")).is_ok());
    assert!(driven.join("keep.txt").exists());

    // 3. Links inside the driven folder (direct or through a symlinked ancestor), a link that IS
    // a driven agent's folder, and moving a link into the driven folder are all refused (423).
    for (what, path, payload) in [
        (
            "delete link inside driven folder",
            format!("{files}/delete"),
            json!({ "path": "driven/inner-link" }),
        ),
        (
            "rename link inside driven folder",
            format!("{files}/rename"),
            json!({ "from": "driven/inner-link", "to": "moved-inner" }),
        ),
        (
            "delete link inside driven folder via symlink ancestor",
            format!("{files}/delete"),
            json!({ "path": "link-renamed/inner-link" }),
        ),
        (
            "rename link inside driven folder via symlink ancestor",
            format!("{files}/rename"),
            json!({ "from": "link-renamed/inner-link", "to": "moved-inner" }),
        ),
        (
            "delete link that is a driven agent folder",
            format!("{files}/delete"),
            json!({ "path": "agent-link" }),
        ),
        (
            "rename link that is a driven agent folder",
            format!("{files}/rename"),
            json!({ "from": "agent-link", "to": "moved-agent-link" }),
        ),
        (
            "rename link into driven folder",
            format!("{files}/rename"),
            json!({ "from": "link-renamed", "to": "driven/moved-into-driven" }),
        ),
    ] {
        let answer = send(addr, &Method::POST, &path, Some(&payload), As::Nobody).await;
        assert_refused(what, &answer);
    }

    assert!(std::fs::symlink_metadata(driven.join("inner-link")).is_ok());
    assert!(std::fs::symlink_metadata(agent_link).is_ok());
    assert!(std::fs::symlink_metadata(root.join("link-renamed")).is_ok());
    assert!(std::fs::symlink_metadata(driven.join("moved-into-driven")).is_err());
}

/// Discarding a file or folder through the git discard route checks where the
/// target lands with the same destructive landing check the editor uses: an
/// untracked file or folder inside another device's driven agent is refused
/// with 423, never deleted.
#[tokio::test]
async fn git_discard_refuses_targets_landing_in_a_driven_nested_agent() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let wt = root.join("wt");
    let nested = wt.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&wt)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "t@example.com"]);
    run(&["config", "user.name", "t"]);
    std::fs::write(wt.join("f.txt"), "one\n").unwrap();
    run(&["add", "f.txt"]);
    run(&["commit", "-q", "-m", "init"]);
    std::fs::write(nested.join("draft.txt"), "keep\n").unwrap();

    let paths = paths_in(&root);
    {
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        store
            .upsert_project(&ProjectConfig {
                id: "p1".to_string(),
                path: root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::new(),
            })
            .expect("save project");
        store
            .create_session(&managed_agent("s1", "feat", &wt))
            .expect("save s1");
        let now = chrono::Utc::now();
        store
            .create_session(&dux_core::model::AgentSession {
                id: "s_nested".to_string(),
                slot_tab_id: "s_nested-slot".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                title: Some("nested-agent".to_string()),
                started_providers: Vec::new(),
                desired_running: true,
                auto_reopen_enabled: false,
                status: dux_core::model::SessionStatus::Detached,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Folder(
                    dux_core::model::FolderWorkspace::chosen(nested.to_string_lossy().into_owned()),
                ),
            })
            .expect("save s_nested");
    }

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    let handle = spawn_test_engine(engine, &tmp);
    let app = router(handle);
    let addr = serve_on_loopback(app).await;

    let mut owner_page = Page::open(addr, FIREFOX).await;
    let socket = owner_page.show(addr, "/ws/sessions/s_nested/pty").await;
    owner_page.type_into(socket).await;
    wait_until_driving(addr, &owner_page.events, 1).await;

    let answer = send(
        addr,
        &Method::POST,
        "/api/v1/sessions/s1/git/discard",
        Some(&json!({ "path": "nested/draft.txt", "kind": "file" })),
        As::Nobody,
    )
    .await;
    assert_refused("git discard file inside driven nested agent", &answer);
    assert!(nested.join("draft.txt").exists());

    let answer = send(
        addr,
        &Method::POST,
        "/api/v1/sessions/s1/git/discard",
        Some(&json!({ "path": "nested", "kind": "directory", "files": 1 })),
        As::Nobody,
    )
    .await;
    assert_refused("git discard folder holding driven nested agent", &answer);
    assert!(nested.join("draft.txt").exists());
}

/// A worktree `kept` that a project terminal's shell stands in, and the
/// question deleting it puts: the terminal's id, the body that answers
/// "stop them and delete", and the pid of the program that stands there.
struct KeptWorktree {
    addr: SocketAddr,
    _tmp: dux_core::test_scratch::ScratchDir,
    kept: std::path::PathBuf,
    terminal: String,
    answer: serde_json::Value,
    pid: u32,
}

async fn a_worktree_a_terminal_stands_in() -> KeptWorktree {
    let (addr, tmp) = boot_with_terminal(
        "sh",
        &[
            "-c",
            "cd worktrees/p1/kept && touch ../ready && exec sleep 60",
        ],
    )
    .await;
    let kept = tmp.path().join("worktrees").join("p1").join("kept");
    let added = dux_core::test_git::fixture_git()
        .args(["worktree", "add", "-q", "-b", "kept", "--"])
        .arg(&kept)
        .current_dir(tmp.path())
        .status()
        .expect("spawn git")
        .success();
    assert!(added, "git worktree add failed");
    let (terminal, _) = create_terminal_as(addr, "/api/v1/projects/p1/terminals", As::Nobody).await;
    let ready = kept.with_file_name("ready");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the shell never cd'd"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let deletion = format!("/api/v1/projects/p1/worktrees?path={}", kept.display());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let question = loop {
        let (status, body) = send(addr, &Method::DELETE, &deletion, None, As::Nobody).await;
        assert_eq!(status, 409, "the shell keeps the worktree: {body}");
        let question: serde_json::Value = serde_json::from_str(&body).expect("a refusal");
        if question["ask"]["kind"] == "stop_programs" {
            break question;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the removal never asked: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let target = &question["ask"]["target"];
    let answer = json!({
        "asked": target["asked"],
        "folder": target["folder"],
        "delete_branch": target["delete_branch"],
        "programs": target["programs"],
    });

    let pid = target["programs"][0]["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .expect("the program's pid");
    KeptWorktree {
        addr,
        _tmp: tmp,
        kept,
        terminal,
        answer,
        pid,
    }
}

/// Whether the process is still running, not a zombie waiting to be reaped.
fn running(pid: u32) -> bool {
    let listed = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("run ps");
    let state = String::from_utf8_lossy(&listed.stdout);
    let state = state.trim();
    !state.is_empty() && !state.starts_with('Z')
}

/// A device that dropped off the network while it drove the project terminal
/// a kept worktree's question names is in the way of stopping that terminal's
/// program: the stop is refused naming it, as other guarded confirmations
/// are, and a dialog that sends back the keys of who it showed goes ahead
/// over exactly them, stopping the program and finishing the delete.
#[tokio::test]
async fn stopping_a_program_whose_terminal_a_lost_driver_had_goes_ahead_over_exactly_it() {
    let KeptWorktree {
        addr,
        _tmp,
        kept,
        terminal,
        answer,
        pid,
    } = a_worktree_a_terminal_stands_in().await;

    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver
        .show(addr, &format!("/ws/projects/p1/terminals/{terminal}/pty"))
        .await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;
    look_at(&mut driver.sockets[socket]).await;
    drop(driver.sockets.remove(socket));

    let stop = "/api/v1/projects/p1/worktrees/stop-programs";
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let refused = loop {
        let refused = send(addr, &Method::POST, stop, Some(&answer), As::Nobody).await;
        if refused.0 != 423 {
            break refused;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the lost driver never let go of the row"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        refused.0, 409,
        "the lost driver is in the way: {}",
        refused.1
    );
    let attached: serde_json::Value = serde_json::from_str(&refused.1).expect("the blockers");
    let keys: Vec<&str> = attached["blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|blocker| blocker["key"].as_str())
        .collect();
    assert_eq!(keys.len(), 1, "the lost driver alone: {}", refused.1);
    assert_eq!(attached["blockers"][0]["driving"], false, "{}", refused.1);
    assert!(kept.exists(), "nothing was removed");
    assert!(running(pid), "the refused stop signalled nothing");

    let over_them = format!("{stop}?force_connected={}", keys.join(","));
    let (status, body) = send(addr, &Method::POST, &over_them, Some(&answer), As::Nobody).await;
    assert_eq!(status, 200, "over exactly who was shown: {body}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while kept.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the worktree was never removed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Stopping a program whose terminal another device drives right now is
/// refused where the route is served, naming the driver; the program keeps
/// running and the worktree stays.
#[tokio::test]
async fn stopping_a_program_whose_terminal_another_device_drives_is_refused_and_signals_nothing() {
    let KeptWorktree {
        addr,
        _tmp,
        kept,
        terminal,
        answer,
        pid,
    } = a_worktree_a_terminal_stands_in().await;

    let mut driver = Page::open(addr, FIREFOX).await;
    let socket = driver
        .show(addr, &format!("/ws/projects/p1/terminals/{terminal}/pty"))
        .await;
    driver.type_into(socket).await;
    wait_until_driving(addr, &driver.events, 1).await;

    let refused = send(
        addr,
        &Method::POST,
        "/api/v1/projects/p1/worktrees/stop-programs",
        Some(&answer),
        As::Nobody,
    )
    .await;
    assert_refused("stop the programs under a driven terminal", &refused);
    assert!(running(pid), "the refused stop signalled nothing");
    assert!(kept.exists(), "nothing was removed");
}
