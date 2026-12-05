//! The ordering commands as a person runs them: the command line's own client
//! reads the lists, sends each change with `?operation=1` and follows its record,
//! against this server's routes over its control socket. A list the client sends
//! as "expected" that stops matching what the engine compares it with is refused
//! as changed, and fails these tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::{Request, StatusCode};
use dux_core::client::connect::{Client, Target, connect};
use dux_core::client::workspace::{self, IfAttached, MoveTo, Planned};
use tower::ServiceExt;

const WAIT: Option<Duration> = Some(Duration::from_secs(20));

fn project(id: &str, path: &Path) -> dux_core::config::ProjectConfig {
    dux_core::config::ProjectConfig {
        id: id.to_string(),
        path: path.to_string_lossy().into_owned(),
        name: Some(id.to_string()),
        default_provider: None,
        leading_branch: None,
        auto_reopen_agents: None,
        startup_command: None,
        env: std::collections::BTreeMap::new(),
    }
}

fn agent(
    id: &str,
    worktree: &Path,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> dux_core::model::AgentSession {
    let mut agent = crate::test_support::sample_agent(id);
    agent.updated_at = updated_at;
    if let dux_core::model::AgentWorkspace::Managed(managed) = &mut agent.workspace {
        managed.worktree_path = worktree.to_string_lossy().into_owned();
    }
    agent
}

/// A dux with projects `p1` and `p2`, agents `a1` (updated last) and `a2`,
/// and `a1`'s tabs stored out of id order, serving on its control socket.
/// Its `[ui] agent_sort` is a word the engine does not know, which both the
/// listing and the engine read as `active`.
fn serve(tmp: &Path) -> (axum::Router, PathBuf) {
    let now = chrono::Utc::now();
    for dir in ["p1", "p2", "a1", "a2"] {
        std::fs::create_dir_all(tmp.join(dir)).unwrap();
    }
    std::fs::create_dir_all(tmp.join("worktrees")).unwrap();
    let store = dux_core::storage::SessionStore::open(&tmp.join("sessions.sqlite3")).unwrap();
    store
        .upsert_project(&project("p1", &tmp.join("p1")))
        .unwrap();
    store
        .upsert_project(&project("p2", &tmp.join("p2")))
        .unwrap();
    store
        .create_session(&agent("a1", &tmp.join("a1"), now))
        .unwrap();
    store
        .create_session(&agent(
            "a2",
            &tmp.join("a2"),
            now - chrono::Duration::hours(1),
        ))
        .unwrap();
    for (id, sort_order) in [("a1-t3", 1), ("a1-t2", 2)] {
        store
            .insert_agent_tab(&dux_core::model::AgentTab {
                id: id.to_string(),
                session_id: "a1".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                sort_order,
                created_at: now,
            })
            .unwrap();
    }
    drop(store);

    let mut engine = crate::test_support::unstarted_test_engine(tmp);
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = Vec::new();
    engine.config.ui.agent_sort = "not-a-sort".to_string();
    let warning =
        dux_core::control_socket::open(&mut engine.single_instance_lock, &tmp.join("ctl.sock"));
    assert_eq!(warning, None);
    let listener = crate::control_socket::listener_of(&engine).expect("a control socket");
    let (handle, _join) = crate::test_support::spawn_test_engine(engine);
    let app = crate::server::router(handle);
    crate::control_socket::spawn_control_leg(app.clone(), listener, std::future::pending())
        .unwrap();
    (app, tmp.join("dux.lock"))
}

async fn post_json(app: &axum::Router, uri: &str, body: serde_json::Value) -> serde_json::Value {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        status == StatusCode::OK || status == StatusCode::CREATED,
        "{uri}: {status} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

/// What the command prints for `planned`: its "nothing moved" sentence, or
/// the outcome of sending it and following its record.
fn run(client: &Client, planned: &Planned) -> String {
    if let Some(message) = planned.nothing_message() {
        return message.to_string();
    }
    workspace::perform(client, planned, WAIT).unwrap_or_else(|refused| {
        panic!(
            "{:?}: {} ({:?})",
            planned.question, refused.message, refused.exit
        )
    })
}

/// Run the command-line half on a thread of its own, as the client blocks.
async fn command_line<T: Send + 'static>(
    lock: &Path,
    commands: impl FnOnce(&Client) -> T + Send + 'static,
) -> T {
    let lock = lock.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let client = connect(&Target::Local, &lock).expect("reach the dux");
        commands(&client)
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_ordering_command_moves_its_row_through_the_real_routes() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let (app, lock) = serve(tmp.path());

    let (moved, again) = command_line(&lock, |client| {
        let planned = workspace::agents_move(client, "a2", MoveTo::Top, IfAttached::Refuse)
            .expect("plan the agent move");
        let moved = run(client, &planned);
        let again = workspace::agents_move(client, "a2", MoveTo::Top, IfAttached::Refuse)
            .expect("plan it again");
        (moved, run(client, &again))
    })
    .await;
    assert_eq!(
        moved,
        "Moved agent a2-title to position 1 of 2 in the sidebar. The sidebar is now in your own manual order.\n"
    );
    assert_eq!(
        again,
        "Agent a2-title is already at the top of the sidebar, so nothing moved.\n"
    );

    // Two terminal rows, put in an order that is not the order they opened in.
    let first = post_json(&app, "/api/v1/projects/p1/terminals", serde_json::json!({})).await;
    let second = post_json(&app, "/api/v1/projects/p1/terminals", serde_json::json!({})).await;
    let first = first["terminal_id"].as_str().unwrap().to_string();
    let second = second["terminal_id"].as_str().unwrap().to_string();
    post_json(
        &app,
        "/api/v1/terminals/reorder",
        serde_json::json!({ "terminal_ids": [second, first] }),
    )
    .await;

    let terminal = first.clone();
    let (moved, again) = command_line(&lock, move |client| {
        let planned = workspace::terminals_move(client, &terminal, MoveTo::Top, IfAttached::Refuse)
            .expect("plan the terminal move");
        let moved = run(client, &planned);
        let again = workspace::terminals_move(client, &terminal, MoveTo::Top, IfAttached::Refuse)
            .expect("plan it again");
        (moved, run(client, &again))
    })
    .await;
    assert!(
        moved.starts_with("Moved terminal row ") && moved.contains(" to position 1 of 4 "),
        "{moved}"
    );
    assert!(
        again.ends_with(" is already at the top of the sidebar, so nothing moved.\n"),
        "{again}"
    );

    let (moved, again) = command_line(&lock, |client| {
        let planned = workspace::projects_move(client, "p2", MoveTo::Top).expect("plan");
        let moved = run(client, &planned);
        let again = workspace::projects_move(client, "p2", MoveTo::Top).expect("plan it again");
        (moved, run(client, &again))
    })
    .await;
    assert_eq!(
        moved,
        "Moved project p2 to position 1 of 2 among projects.\n"
    );
    assert_eq!(
        again,
        "Project p2 is already first among the projects, so nothing moved.\n"
    );

    let (moved, again) = command_line(&lock, |client| {
        let planned = workspace::tabs_move(client, "a1", "a1-t2", MoveTo::Top, IfAttached::Refuse)
            .expect("plan the tab move");
        let moved = run(client, &planned);
        let again = workspace::tabs_move(client, "a1", "a1-t2", MoveTo::Top, IfAttached::Refuse)
            .expect("plan it again");
        (moved, run(client, &again))
    })
    .await;
    assert!(
        moved.contains(" to position 1 of 3 in agent a1-title's tabs."),
        "{moved}"
    );
    assert!(
        again.contains(" is already at the start of agent a1-title's tabs"),
        "{again}"
    );

    let (sorted, again) = command_line(&lock, |client| {
        let planned = workspace::agents_sort(client, "name").expect("plan the sort");
        let sorted = run(client, &planned);
        let again = workspace::agents_sort(client, "name").expect("plan it again");
        (sorted, run(client, &again))
    })
    .await;
    assert!(sorted.contains("name"), "{sorted}");
    assert_eq!(
        again,
        "The sidebar already sorts by \"name\", so nothing changed.\n"
    );
}
