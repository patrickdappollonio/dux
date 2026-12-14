//! End-to-end tests for a dux-created standalone agent's plain-folder Changes
//! pane routes:
//!
//! - `GET  /api/v1/sessions/:id/changes`
//! - `GET  /api/v1/sessions/:id/changes/children`
//! - `POST /api/v1/sessions/:id/changes/discard`
//! - `POST /api/v1/sessions/:id/files/diff`
//! - `POST /api/v1/sessions/:id/git/refresh-changes`

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::Router;
use dux_core::agent_folders::MARKER_FILE_NAME;
use dux_core::storage::SessionStore;
use dux_web::bootstrap::bootstrap_engine;
use dux_web::changes::{PollTimings, with_poll_timings};
use dux_web::engine_actor::spawn_engine_thread_with_tick;
use dux_web::server::{AppState, RouterParams, build_app};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

#[path = "support/engine_tick.rs"]
mod engine_tick;
use engine_tick::TEST_ENGINE_TICK;
#[path = "support/serve.rs"]
mod serve;
use serve::serve_on_loopback;
#[path = "support/paths.rs"]
mod paths;
use paths::paths_in;

fn standalone_session(
    id: &str,
    folder: dux_core::model::FolderWorkspace,
) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: Some(id.to_string()),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Folder(folder),
    }
}

struct Fixture {
    addr: SocketAddr,
    made: PathBuf,
    chosen: PathBuf,
    outside: PathBuf,
    _tmp: dux_core::test_scratch::ScratchDir,
}

async fn boot_with_timings(timings: Option<PollTimings>) -> Fixture {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let paths = paths_in(&root);
    let created =
        dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made").expect("create");
    let chosen = root.join("my-notes");
    std::fs::create_dir(&chosen).expect("create chosen dir");
    std::fs::create_dir(chosen.join("sub")).expect("create chosen sub");
    std::fs::write(chosen.join("mine.txt"), "mine\n").expect("write mine.txt");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).expect("create outside dir");
    std::fs::write(outside.join("victim.txt"), "keep\n").expect("write victim.txt");

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    store
        .create_session(&standalone_session(
            "made",
            dux_core::model::FolderWorkspace {
                folder_path: created.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            },
        ))
        .expect("create made");
    store
        .create_session(&standalone_session(
            "chosen",
            dux_core::model::FolderWorkspace::chosen(chosen.to_string_lossy().into_owned()),
        ))
        .expect("create chosen");
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = match timings {
        Some(t) => with_poll_timings(t, || {
            build_app(
                handle,
                Router::<AppState>::new(),
                RouterParams::plain_http(),
            )
        }),
        None => build_app(
            handle,
            Router::<AppState>::new(),
            RouterParams::plain_http(),
        ),
    };
    let addr = serve_on_loopback(app).await;

    // Wait for startup folder probes to classify both standalone sessions as `no_repo`.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let made_view = get_json(addr, "/api/v1/sessions/made").await.1;
        let chosen_view = get_json(addr, "/api/v1/sessions/chosen").await.1;
        if made_view["workspace"]["repo_status"] == "no_repo"
            && chosen_view["workspace"]["repo_status"] == "no_repo"
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "folder probes never settled: made={made_view} chosen={chosen_view}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    Fixture {
        addr,
        made: created.path,
        chosen,
        outside,
        _tmp: tmp,
    }
}

async fn get_json(addr: SocketAddr, path: &str) -> (u16, serde_json::Value) {
    let resp = reqwest::get(format!("http://{addr}{path}"))
        .await
        .expect("GET");
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap_or(serde_json::Value::Null);
    (status, body)
}

async fn post_answer(
    addr: SocketAddr,
    path: &str,
    body: serde_json::Value,
) -> (u16, Option<String>, Option<String>, serde_json::Value) {
    let resp = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .json(&body)
        .send()
        .await
        .expect("POST");
    let status = resp.status().as_u16();
    let reason = resp
        .headers()
        .get("x-dux-reason")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let subject = resp
        .headers()
        .get("x-dux-subject")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let json_body = resp.json().await.unwrap_or(serde_json::Value::Null);
    (status, reason, subject, json_body)
}

#[tokio::test]
async fn dux_created_empty_folder_lists_nothing_and_hides_marker() {
    let fx = boot_with_timings(None).await;
    assert!(fx.made.join(MARKER_FILE_NAME).exists());

    let (status, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["staged"], json!([]));
    assert_eq!(body["unstaged"], json!([]));
}

#[tokio::test]
async fn dux_created_folder_lists_files_and_folded_dirs_lazily_and_expands_on_demand() {
    let fx = boot_with_timings(None).await;
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/input.json"), "1\n2\n3\n4\n5\n").unwrap();
    std::fs::create_dir(fx.made.join("scripts")).unwrap();
    std::fs::write(fx.made.join("scripts/run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::write(fx.made.join("notes.md"), "a\nb\nc\nd\ne\n").unwrap();
    std::fs::write(fx.made.join("img.bin"), [0_u8, 1, 2, 3]).unwrap();

    // A chmod 000 directory proves listing the parent does not read inside folded folders.
    let locked = fx.made.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("hidden.txt"), "x\n").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    let (refresh_status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/git/refresh-changes",
        json!({}),
    )
    .await;
    let (status, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(refresh_status, 200);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["staged"], json!([]));
    let unstaged = body["unstaged"].as_array().expect("unstaged array");
    let paths: Vec<&str> = unstaged
        .iter()
        .map(|row| row["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        vec!["data", "img.bin", "locked", "notes.md", "scripts"]
    );

    assert_eq!(unstaged[0]["kind"], "directory");
    assert!(
        unstaged[0].get("file_count").is_none(),
        "folded plain folder omits unknown file_count: {}",
        unstaged[0]
    );
    assert!(unstaged[0]["fingerprint"].as_str().is_some());

    assert_eq!(unstaged[1]["binary"], true);
    assert_eq!(unstaged[1]["additions"], 0);
    assert_eq!(unstaged[3]["status"], "?");
    assert_eq!(unstaged[3]["additions"], 5);
    assert_eq!(unstaged[3]["binary"], false);

    // Expanding `data` reads one level of `data`.
    let (child_status, child_body) = get_json(
        fx.addr,
        "/api/v1/sessions/made/changes/children?dir=data&side=unstaged",
    )
    .await;
    assert_eq!(child_status, 200, "{child_body}");
    assert_eq!(child_body["dir"], "data");
    assert_eq!(child_body["side"], "unstaged");
    let children = child_body["children"].as_array().expect("children");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["path"], "data/input.json");
    assert_eq!(children[0]["additions"], 5);

    // Staged children and escaping paths are refused.
    let (staged_status, _) = get_json(
        fx.addr,
        "/api/v1/sessions/made/changes/children?dir=data&side=staged",
    )
    .await;
    assert_eq!(staged_status, 400);
    let (escape_status, _) = get_json(
        fx.addr,
        "/api/v1/sessions/made/changes/children?dir=../outside&side=unstaged",
    )
    .await;
    assert_eq!(escape_status, 400);
}

#[tokio::test]
async fn discard_deletes_file_and_folder_and_refuses_marker_escapes_and_non_plain_sessions() {
    let fx = boot_with_timings(None).await;
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::fs::create_dir_all(fx.made.join("data/sub")).unwrap();
    std::fs::write(fx.made.join("data/sub/a.txt"), "a\n").unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("escape-dir")).unwrap();
    std::os::unix::fs::symlink(fx.outside.join("victim.txt"), fx.made.join("escape-file")).unwrap();

    // Marker is refused with x-dux-reason and a name chip.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": MARKER_FILE_NAME }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_eq!(body["error"], "refused");
    assert!(
        body["segments"]
            .as_array()
            .is_some_and(|segs| segs.iter().any(|s| s["name"] == MARKER_FILE_NAME)),
        "expected name chip for marker in {body}"
    );
    assert!(fx.made.join(MARKER_FILE_NAME).exists());

    // Traversal and escaping symlink ancestors are refused with x-dux-reason and name chips.
    for bad in ["../outside/victim.txt", "escape-dir/victim.txt"] {
        let (status, reason, _, body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": bad }),
        )
        .await;
        assert_eq!(status, 400, "{bad}: {body}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{bad}: {body}");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == bad)),
            "expected name chip for {bad} in {body}"
        );
    }
    // Discarding a symlink itself removes only the link, leaving the outside target intact.
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "escape-file" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(std::fs::symlink_metadata(fx.made.join("escape-file")).is_err());
    assert!(fx.outside.join("victim.txt").exists());

    // Missing file returns 404 unknown/file.
    let (status, reason, subject, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "no-such.md" }),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(reason.as_deref(), Some("unknown"));
    assert_eq!(subject.as_deref(), Some("file"));

    // User-chosen standalone folder is refused.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/chosen/changes/discard",
        json!({ "path": "mine.txt" }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert!(fx.chosen.join("mine.txt").exists());

    // Unknown session returns 404 unknown/session.
    let (status, reason, subject, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/nope/changes/discard",
        json!({ "path": "a.md" }),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(reason.as_deref(), Some("unknown"));
    assert_eq!(subject.as_deref(), Some("session"));

    // Deleting a file and a folder succeed.
    let (status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "notes.md" }),
    )
    .await;
    assert_eq!(status, 200);
    assert!(!fx.made.join("notes.md").exists());

    let (status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "data" }),
    )
    .await;
    assert_eq!(status, 200);
    assert!(!fx.made.join("data").exists());
    assert!(fx.made.join(MARKER_FILE_NAME).exists());
}

#[tokio::test]
async fn discard_refuses_the_marker_under_another_spelling() {
    let fx = boot_with_timings(None).await;
    let alias_name = MARKER_FILE_NAME.to_uppercase();
    let marker_alias = fx.made.join(&alias_name);
    let case_insensitive = std::fs::symlink_metadata(&marker_alias).is_ok();
    if case_insensitive {
        // On a case-insensitive disk, the uppercase spelling names the marker's own entry,
        // so discarding it must be refused with a sentence saying it is the same file as the mark.
        let (status, reason, _, body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": alias_name }),
        )
        .await;
        assert_eq!(status, 422, "marker under another spelling: {body}");
        assert_eq!(reason.as_deref(), Some("refused"));
        assert_answer_sentence(&body, "refused", Some(&alias_name));
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|m| m.contains("is the same file as")),
            "refusal must say the entry is the same file as the mark: {body}"
        );
        assert!(fx.made.join(MARKER_FILE_NAME).exists());
    } else {
        // On a case-sensitive disk, a hard link under that uppercase name is a distinct entry
        // belonging to the user; deleting it removes only the hard link and keeps the mark.
        std::fs::hard_link(fx.made.join(MARKER_FILE_NAME), &marker_alias).unwrap();
        let (status, reason, _, body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": alias_name }),
        )
        .await;
        assert_eq!(
            status, 200,
            "distinct hard link on case-sensitive disk: {body} {reason:?}"
        );
        assert!(std::fs::symlink_metadata(&marker_alias).is_err());
        assert!(fx.made.join(MARKER_FILE_NAME).exists());
    }
}

#[tokio::test]
async fn discard_allows_deleting_a_hard_link_to_the_marker_and_keeps_the_marker() {
    let fx = boot_with_timings(None).await;
    let marker_before = std::fs::read(fx.made.join(MARKER_FILE_NAME)).unwrap();
    let user_link = fx.made.join("my-hardlink.txt");
    std::fs::hard_link(fx.made.join(MARKER_FILE_NAME), &user_link).unwrap();

    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "my-hardlink.txt" }),
    )
    .await;
    assert_eq!(
        status, 200,
        "a person's hard link under another name should be deletable: {body} {reason:?}"
    );
    assert!(
        std::fs::symlink_metadata(&user_link).is_err(),
        "the hard link should be removed"
    );
    assert_eq!(
        std::fs::read(fx.made.join(MARKER_FILE_NAME)).unwrap(),
        marker_before,
        "dux's own mark entry and its contents must survive"
    );
}

#[tokio::test]
async fn discard_never_deletes_marker_through_in_folder_link_or_linked_folder() {
    let fx = boot_with_timings(None).await;
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(".", fx.made.join("self")).unwrap();
    std::fs::create_dir(fx.made.join("sub")).unwrap();
    std::os::unix::fs::symlink("..", fx.made.join("sub/up")).unwrap();
    std::os::unix::fs::symlink(format!("../{MARKER_FILE_NAME}"), fx.made.join("sub/mark")).unwrap();

    for spelling in [
        format!("self/{MARKER_FILE_NAME}"),
        format!("self/self/{MARKER_FILE_NAME}"),
        format!("sub/up/{MARKER_FILE_NAME}"),
    ] {
        let (status, reason, _, body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": spelling }),
        )
        .await;
        assert_eq!(status, 422, "{spelling}: {body}");
        assert_eq!(reason.as_deref(), Some("refused"), "{spelling}: {body}");
        assert_eq!(body["error"], "refused", "{spelling}: {body}");
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == MARKER_FILE_NAME)),
            "expected marker chip for {spelling}: {body}"
        );
        assert!(
            fx.made.join(MARKER_FILE_NAME).exists(),
            "marker must survive discard of {spelling}"
        );
    }

    // Traversing an in-folder symlink to another file is also refused.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "self/notes.md" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(reason.as_deref(), Some("invalid"), "{body}");
    assert!(
        body["segments"]
            .as_array()
            .is_some_and(|segs| segs.iter().any(|s| s["name"] == "self/notes.md")),
        "expected path chip in {body}"
    );
    assert!(fx.made.join("notes.md").exists());

    // Discarding a folder holding links back to root/marker removes only that folder.
    let (status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "sub" }),
    )
    .await;
    assert_eq!(status, 200);
    assert!(!fx.made.join("sub").exists());
    assert!(fx.made.join(MARKER_FILE_NAME).exists());

    // Discarding `self` removes only the link itself, leaving the marker and folder intact.
    let (status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "self" }),
    )
    .await;
    assert_eq!(status, 200);
    assert!(std::fs::symlink_metadata(fx.made.join("self")).is_err());
    assert!(fx.made.join(MARKER_FILE_NAME).exists());
    assert!(fx.made.join("notes.md").exists());
}

#[tokio::test]
async fn diff_route_opens_plain_folder_file_as_all_insert_and_refuses_chosen_folder() {
    let fx = boot_with_timings(None).await;
    std::fs::write(fx.made.join("notes.md"), "line one\nline two\n").unwrap();

    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/diff",
        json!({ "path": "notes.md" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["path"], "notes.md");
    assert_eq!(body["original"], "");
    assert_eq!(body["modified"], "line one\nline two\n");
    assert_eq!(body["binary"], false);

    let (chosen_status, chosen_reason, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/chosen/files/diff",
        json!({ "path": "mine.txt" }),
    )
    .await;
    assert_eq!(chosen_status, 422);
    assert_eq!(chosen_reason.as_deref(), Some("refused"));
}

#[tokio::test]
async fn git_init_transitions_dux_created_folder_to_git_view_on_refresh() {
    let fx = boot_with_timings(None).await;
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();

    let run = |args: &[&str]| {
        let ok = dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(&fx.made)
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["add", "notes.md"]);

    let (refresh_status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/git/refresh-changes",
        json!({}),
    )
    .await;
    assert_eq!(refresh_status, 200);

    let (sess_status, sess_body) = get_json(fx.addr, "/api/v1/sessions/made").await;
    assert_eq!(sess_status, 200);
    assert_eq!(sess_body["workspace"]["repo_status"], "working_repo");

    let (changes_status, changes_body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(changes_status, 200, "{changes_body}");
    let staged = changes_body["staged"].as_array().expect("staged");
    assert!(
        staged
            .iter()
            .any(|row| row["path"] == "notes.md" && row["status"] == "A"),
        "expected staged notes.md after git init, got {changes_body}"
    );

    // Plain-folder discard refuses once the folder is a git repository.
    let (discard_status, reason, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "notes.md" }),
    )
    .await;
    assert_eq!(discard_status, 422);
    assert_eq!(reason.as_deref(), Some("refused"));
}

#[tokio::test]
async fn chosen_folder_without_repo_stays_quiet() {
    let fx = boot_with_timings(None).await;
    let (status, body) = get_json(fx.addr, "/api/v1/sessions/chosen/changes").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["staged"], json!([]));
    assert_eq!(body["unstaged"], json!([]));

    let (child_status, child_body) = get_json(
        fx.addr,
        "/api/v1/sessions/chosen/changes/children?dir=sub&side=unstaged",
    )
    .await;
    assert_eq!(child_status, 422, "{child_body}");
    assert_eq!(child_body["error"], "refused");

    let (refresh_status, refresh_reason, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/chosen/git/refresh-changes",
        json!({}),
    )
    .await;
    assert_eq!(refresh_status, 422);
    assert_eq!(refresh_reason.as_deref(), Some("refused"));
}

#[tokio::test]
async fn poller_refreshes_watched_plain_folder_on_create_and_delete() {
    let fx = boot_with_timings(Some(PollTimings {
        active: Duration::from_millis(30),
        idle: Duration::from_millis(40),
        existence: Duration::from_millis(100),
    }))
    .await;

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws/events", fx.addr))
        .await
        .expect("connect ws");
    ws.send(Message::Text(
        json!({ "subscribe": ["session:made:changes"] })
            .to_string()
            .into(),
    ))
    .await
    .expect("subscribe");

    let (_, first) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(first["unstaged"], json!([]));

    // Writing a file triggers a session.changes event on the poll timer.
    std::fs::write(fx.made.join("added.md"), "one\ntwo\n").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "never saw session.changes for added.md"
        );
        if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(remaining, ws.next()).await
            && let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text)
            && frame["event"] == "session.changes"
            && frame["id"] == "made"
        {
            let (_, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
            if body["unstaged"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["path"] == "added.md"))
            {
                break;
            }
        }
    }

    // Deleting the file triggers another session.changes event and removes it.
    std::fs::remove_file(fx.made.join("added.md")).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "never saw session.changes for delete");
        if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(remaining, ws.next()).await
            && let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text)
            && frame["event"] == "session.changes"
            && frame["id"] == "made"
        {
            let (_, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
            if body["unstaged"] == json!([]) {
                break;
            }
        }
    }
}

#[tokio::test]
async fn poller_emits_changes_tick_to_subscriber_when_top_level_is_unchanged() {
    let fx = boot_with_timings(Some(PollTimings {
        active: Duration::from_millis(30),
        idle: Duration::from_millis(40),
        existence: Duration::from_millis(100),
    }))
    .await;
    std::fs::create_dir_all(fx.made.join("data/sub")).unwrap();
    std::fs::write(fx.made.join("data/sub/deep.txt"), "before\n").unwrap();

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws/events", fx.addr))
        .await
        .expect("connect ws");
    ws.send(Message::Text(
        json!({ "subscribe": ["session:made:changes"] })
            .to_string()
            .into(),
    ))
    .await
    .expect("subscribe");

    let (status, first) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{first}");
    let rev_before = first["rev"].as_u64().expect("initial rev");

    // Change a file two levels deep: top-level rows and `data`'s own stat stay unchanged,
    // so the poller must deliver `session.changes.tick` without bumping `rev`.
    std::fs::write(fx.made.join("data/sub/deep.txt"), "after\nmore\n").unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "never saw session.changes.tick for unchanged plain folder"
        );
        if let Ok(Some(Ok(Message::Text(text)))) = tokio::time::timeout(remaining, ws.next()).await
            && let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text)
            && frame["event"] == "session.changes.tick"
            && frame["id"] == "made"
        {
            assert!(
                frame.get("rev").is_none() || frame["rev"].is_null(),
                "tick frame should carry no rev: {frame}"
            );
            break;
        }
    }

    let (status_after, after) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status_after, 200, "{after}");
    assert_eq!(
        after["rev"].as_u64(),
        Some(rev_before),
        "unchanged top-level poll must leave list rev unchanged: {after}"
    );
}

async fn open_ws_with_ua(
    addr: SocketAddr,
    path: &str,
    user_agent: &str,
) -> (
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    serde_json::Value,
) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("build ws request");
    request
        .headers_mut()
        .insert("user-agent", user_agent.parse().expect("valid ua"));
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("connect ws");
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
    panic!("{path} never sent connected frame");
}

async fn wait_driving_count(addr: SocketAddr, events_id: &str, want: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let listed: serde_json::Value =
            reqwest::get(format!("http://{addr}/api/v1/server/connections"))
                .await
                .expect("GET connections")
                .json()
                .await
                .expect("connections json");
        let driving = listed
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["id"] == events_id)
            .flat_map(|entry| entry["attachments"].as_array().cloned().unwrap_or_default())
            .filter(|att| att["driving"] == true)
            .count();
        if driving == want {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{events_id} drives {driving} panes, want {want}: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn take_over_session(
    addr: SocketAddr,
    session_id: &str,
    events_id: &str,
    page: &str,
    ua: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (mut pty, _) = open_ws_with_ua(
        addr,
        &format!("/ws/sessions/{session_id}/pty?events={events_id}&page={page}"),
        ua,
    )
    .await;
    pty.send(Message::Text(
        r#"{"rows":30,"cols":100,"takeover":true}"#.into(),
    ))
    .await
    .expect("take over");
    pty
}

async fn boot_two_live_plain_folders(
    root: &std::path::Path,
) -> (
    SocketAddr,
    std::path::PathBuf,
    std::path::PathBuf,
    std::thread::JoinHandle<()>,
) {
    let paths = paths_in(root);
    let agents_dir = root.join("agents");
    let made = dux_core::agent_folders::create_agent_folder(&agents_dir, "made").expect("made");
    let other = dux_core::agent_folders::create_agent_folder(&agents_dir, "other").expect("other");
    std::fs::write(made.path.join("notes.md"), "hello\n").expect("write made");
    std::fs::write(other.path.join("x"), "other\n").expect("write other");

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    for (id, folder) in [("made", &made), ("other", &other)] {
        let mut session = standalone_session(
            id,
            dux_core::model::FolderWorkspace {
                folder_path: folder.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(folder.identity),
            },
        );
        session.desired_running = true;
        store.create_session(&session).expect("create session");
    }
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        dux_core::config::ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let made_view = get_json(addr, "/api/v1/sessions/made").await.1;
        let other_view = get_json(addr, "/api/v1/sessions/other").await.1;
        if made_view["workspace"]["repo_status"] == "no_repo"
            && other_view["workspace"]["repo_status"] == "no_repo"
        {
            break;
        }
        assert!(Instant::now() < deadline, "probes never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (addr, made.path, other.path, join)
}

#[tokio::test]
async fn discard_validates_path_before_row_driver_check_and_refuses_non_driver() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let (addr, made_path, other_path, _join) = boot_two_live_plain_folders(tmp.path()).await;

    // Drive `other` from a phone page while `made` is undriven.
    let phone_ua = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 \
                    (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
    let (_events_other, hello_other) = open_ws_with_ua(addr, "/ws/events", phone_ua).await;
    let events_other_id = hello_other["id"].as_str().unwrap().to_string();
    let page_other = "00000000000000000000000000000001";
    let _pty_other = take_over_session(addr, "other", &events_other_id, page_other, phone_ua).await;
    wait_driving_count(addr, &events_other_id, 1).await;

    // Invalid paths (including `/` and `../<other>/x`) must answer 400 invalid,
    // never 423 driven about `other`.
    let other_name = other_path.file_name().unwrap().to_str().unwrap();
    let into_other = format!("../{other_name}/x");
    for bad in ["/", "/x", "../other/x", into_other.as_str()] {
        let (status, reason, _, body) = post_answer(
            addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": bad }),
        )
        .await;
        assert_eq!(status, 400, "bad path {bad:?} got {status}: {body}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{bad:?}: {body}");
        assert_answer_sentence(&body, "invalid", Some(bad));
    }

    // Now drive `made` from the same phone page.
    let _pty_made = take_over_session(addr, "made", &events_other_id, page_other, phone_ua).await;
    wait_driving_count(addr, &events_other_id, 2).await;

    // A non-driver asking to discard a valid file gets 423 driven, and the file stays on disk.
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/sessions/made/changes/discard"
        ))
        .header("x-dux-page", "00000000000000000000000000000002")
        .json(&json!({ "path": "notes.md" }))
        .send()
        .await
        .expect("POST discard as non-driver");
    assert_eq!(resp.status().as_u16(), 423);
    assert_eq!(
        resp.headers()
            .get("x-dux-reason")
            .and_then(|v| v.to_str().ok()),
        Some("driven")
    );
    assert!(
        made_path.join("notes.md").exists(),
        "file must survive non-driver discard"
    );

    // Even while `made` is driven, invalid paths still answer 400 invalid first.
    for bad in ["/", "/x", "../other/x"] {
        let (status, reason, _, _) = post_answer(
            addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": bad }),
        )
        .await;
        assert_eq!(status, 400, "{bad:?}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{bad:?}");
    }

    // The driving page itself can discard `notes.md`.
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/sessions/made/changes/discard"
        ))
        .header("x-dux-page", page_other)
        .json(&json!({ "path": "notes.md" }))
        .send()
        .await
        .expect("POST discard as driver");
    assert_eq!(resp.status().as_u16(), 200);
    assert!(!made_path.join("notes.md").exists());
}

#[tokio::test]
async fn discard_refuses_symlink_sitting_in_folder_driven_by_another_device() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path();
    let paths = paths_in(root);
    let agents_dir = root.join("agents");
    let made = dux_core::agent_folders::create_agent_folder(&agents_dir, "made").expect("made");
    let nested_dir = made.path.join("sub");
    std::fs::create_dir(&nested_dir).expect("create sub");
    let outside = root.join("outside");
    std::fs::create_dir(&outside).expect("create outside");
    std::fs::write(outside.join("target.txt"), "outside\n").expect("write outside");
    std::fs::write(nested_dir.join("file.txt"), "hello\n").expect("write file");
    std::os::unix::fs::symlink(outside.join("target.txt"), nested_dir.join("link.txt"))
        .expect("create symlink");

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    let mut made_session = standalone_session(
        "made",
        dux_core::model::FolderWorkspace {
            folder_path: made.path.to_string_lossy().into_owned(),
            origin: dux_core::model::FolderOrigin::CreatedByDux(made.identity),
        },
    );
    made_session.desired_running = true;
    store.create_session(&made_session).expect("create made");
    let mut nested_session = standalone_session(
        "nested",
        dux_core::model::FolderWorkspace::chosen(nested_dir.to_string_lossy().into_owned()),
    );
    nested_session.desired_running = true;
    store
        .create_session(&nested_session)
        .expect("create nested");
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        dux_core::config::ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let made_view = get_json(addr, "/api/v1/sessions/made").await.1;
        if made_view["workspace"]["repo_status"] == "no_repo" {
            break;
        }
        assert!(Instant::now() < deadline, "probe never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Drive `nested` (whose folder is `made/sub`) from a phone page while `made` is undriven.
    let phone_ua = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 \
                    (KHTML, like Gecko) Version/18_0 Mobile/15E148 Safari/604.1";
    let (_events, hello) = open_ws_with_ua(addr, "/ws/events", phone_ua).await;
    let events_id = hello["id"].as_str().unwrap().to_string();
    let page_phone = "00000000000000000000000000000001";
    let _pty = take_over_session(addr, "nested", &events_id, page_phone, phone_ua).await;
    wait_driving_count(addr, &events_id, 1).await;

    // Discarding a regular file in `made/sub` through `made` is refused with 423 driven.
    let (file_status, file_reason, _, file_body) = post_answer(
        addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "sub/file.txt" }),
    )
    .await;
    assert_eq!(file_status, 423, "file in driven folder: {file_body}");
    assert_eq!(file_reason.as_deref(), Some("driven"));
    assert!(nested_dir.join("file.txt").exists());

    // Discarding a symlink sitting in `made/sub` through `made` must get the same 423 driven.
    let (link_status, link_reason, _, link_body) = post_answer(
        addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "sub/link.txt" }),
    )
    .await;
    assert_eq!(link_status, 423, "link in driven folder: {link_body}");
    assert_eq!(link_reason.as_deref(), Some("driven"));
    assert!(
        std::fs::symlink_metadata(nested_dir.join("link.txt")).is_ok(),
        "symlink in a folder driven by another device must not be deleted"
    );

    // A link sitting in `made` itself, outside the driven folder, is not in the way
    // even when it points into the driven folder or back at `made`.
    discard_links_outside_the_driven_folder(addr, &made.path, &nested_dir).await;
}

#[tokio::test]
async fn discard_refuses_link_when_another_driven_agent_is_recorded_at_that_link() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path();
    let paths = paths_in(root);
    let agents_dir = root.join("agents");
    let made = dux_core::agent_folders::create_agent_folder(&agents_dir, "made").expect("made");
    let target_dir = root.join("real-target");
    std::fs::create_dir(&target_dir).expect("create target dir");
    let sublink = made.path.join("sublink");
    std::os::unix::fs::symlink(&target_dir, &sublink).expect("create sublink");
    let pointer_to_link = made.path.join("points-at-sublink");
    std::os::unix::fs::symlink(&sublink, &pointer_to_link).expect("create pointer link");

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    let mut made_session = standalone_session(
        "made",
        dux_core::model::FolderWorkspace {
            folder_path: made.path.to_string_lossy().into_owned(),
            origin: dux_core::model::FolderOrigin::CreatedByDux(made.identity),
        },
    );
    made_session.desired_running = true;
    store.create_session(&made_session).expect("create made");
    let mut link_session = standalone_session(
        "at-link",
        dux_core::model::FolderWorkspace::chosen(sublink.to_string_lossy().into_owned()),
    );
    link_session.desired_running = true;
    store.create_session(&link_session).expect("create at-link");
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.providers.commands.insert(
        "claude".to_string(),
        dux_core::config::ProviderCommandConfig {
            command: "cat".to_string(),
            ..Default::default()
        },
    );
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let made_view = get_json(addr, "/api/v1/sessions/made").await.1;
        if made_view["workspace"]["repo_status"] == "no_repo" {
            break;
        }
        assert!(Instant::now() < deadline, "probe never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Drive `at-link` (recorded at `made/sublink`) from a phone while `made` is undriven.
    let phone_ua = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 \
                    (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
    let (_events, hello) = open_ws_with_ua(addr, "/ws/events", phone_ua).await;
    let events_id = hello["id"].as_str().unwrap().to_string();
    let page_phone = "00000000000000000000000000000001";
    let _pty = take_over_session(addr, "at-link", &events_id, page_phone, phone_ua).await;
    wait_driving_count(addr, &events_id, 1).await;

    // Discarding `sublink` itself from `made`'s pane must be refused with 423 driven.
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/v1/sessions/made/changes/discard"
        ))
        .json(&json!({ "path": "sublink" }))
        .send()
        .await
        .expect("POST discard sublink");
    let status = resp.status().as_u16();
    let reason = resp
        .headers()
        .get("x-dux-reason")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body_text = resp.text().await.expect("body text");
    assert_eq!(status, 423, "link recorded as driven folder: {body_text}");
    assert_eq!(reason.as_deref(), Some("driven"), "{body_text}");
    assert!(
        body_text.contains("at-link"),
        "423 refusal should name the driven agent: {body_text}"
    );
    assert!(
        std::fs::symlink_metadata(&sublink).is_ok(),
        "sublink recorded as driven agent's folder must not be deleted"
    );

    // A separate link that only points at `sublink` is not refused.
    let (ptr_status, ptr_reason, _, ptr_body) = post_answer(
        addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": "points-at-sublink" }),
    )
    .await;
    assert_eq!(
        ptr_status, 200,
        "link merely pointing at sublink should succeed: {ptr_body} {ptr_reason:?}"
    );
    assert!(std::fs::symlink_metadata(&pointer_to_link).is_err());
    assert!(std::fs::symlink_metadata(&sublink).is_ok());
}

async fn discard_links_outside_the_driven_folder(
    addr: SocketAddr,
    made: &std::path::Path,
    nested_dir: &std::path::Path,
) {
    let self_link = made.join("self");
    std::os::unix::fs::symlink(".", &self_link).expect("create self link");
    let into_driven = made.join("to-nested");
    std::os::unix::fs::symlink(nested_dir, &into_driven).expect("create link into driven folder");
    for path in ["self", "to-nested"] {
        let (status, reason, _, body) = post_answer(
            addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": path }),
        )
        .await;
        assert_eq!(
            status, 200,
            "link {path} outside the driven folder: {body} {reason:?}"
        );
        assert!(
            std::fs::symlink_metadata(made.join(path)).is_err(),
            "link {path} must be removed"
        );
    }
    assert!(nested_dir.join("file.txt").exists());
    assert!(nested_dir.join("link.txt").exists());
    assert!(made.join(MARKER_FILE_NAME).exists());
}

async fn get_answer(
    addr: SocketAddr,
    path: &str,
) -> (u16, Option<String>, Option<String>, serde_json::Value) {
    let resp = reqwest::get(format!("http://{addr}{path}"))
        .await
        .expect("GET");
    let status = resp.status().as_u16();
    let reason = resp
        .headers()
        .get("x-dux-reason")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let subject = resp
        .headers()
        .get("x-dux-subject")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let json_body = resp.json().await.unwrap_or(serde_json::Value::Null);
    (status, reason, subject, json_body)
}

fn assert_answer_sentence(
    body: &serde_json::Value,
    expected_reason: &str,
    expected_chip: Option<&str>,
) {
    assert_eq!(body["error"], expected_reason, "body={body}");
    let message = body["message"].as_str().expect("message string");
    assert!(
        message.ends_with('.'),
        "answer must be a full sentence ending in a period: {message:?}"
    );
    assert!(
        !message.contains('"'),
        "answer must never quote names: {message:?}"
    );
    if let Some(chip) = expected_chip {
        assert!(
            body["segments"]
                .as_array()
                .is_some_and(|segs| segs.iter().any(|s| s["name"] == chip)),
            "expected name chip {chip:?} in segments: {body}"
        );
    }
}

async fn assert_get_answer(
    addr: SocketAddr,
    path: &str,
    expected_status: u16,
    expected_reason: &str,
    expected_subject: Option<&str>,
    expected_chip: Option<&str>,
) {
    let (status, reason, subject, body) = get_answer(addr, path).await;
    assert_eq!(status, expected_status, "{path}: {body}");
    assert_eq!(reason.as_deref(), Some(expected_reason), "{path}: {body}");
    if let Some(expected_subject) = expected_subject {
        assert_eq!(subject.as_deref(), Some(expected_subject), "{path}: {body}");
    }
    assert_answer_sentence(&body, expected_reason, expected_chip);
}

async fn assert_post_answer(
    addr: SocketAddr,
    path: &str,
    payload: serde_json::Value,
    expected_status: u16,
    expected_reason: &str,
    expected_subject: Option<&str>,
    expected_chip: Option<&str>,
) -> serde_json::Value {
    let (status, reason, subject, body) = post_answer(addr, path, payload).await;
    assert_eq!(status, expected_status, "{path}: {body}");
    assert_eq!(reason.as_deref(), Some(expected_reason), "{path}: {body}");
    if let Some(expected_subject) = expected_subject {
        assert_eq!(subject.as_deref(), Some(expected_subject), "{path}: {body}");
    }
    assert_answer_sentence(&body, expected_reason, expected_chip);
    body
}

async fn check_plain_folder_list_answers(addr: SocketAddr) {
    let base = "/api/v1/sessions/made/changes/children";
    let list_cases = [
        ("?dir=data&side=staged", 400, "invalid", None, None),
        ("?dir=&side=unstaged", 400, "invalid", None, None),
        (
            "?dir=../outside&side=unstaged",
            400,
            "invalid",
            None,
            Some("../outside"),
        ),
        (
            "?dir=escape-dir&side=unstaged",
            422,
            "refused",
            None,
            Some("escape-dir"),
        ),
        (
            "?dir=notes.md&side=unstaged",
            400,
            "invalid",
            None,
            Some("notes.md"),
        ),
        (
            "?dir=missing&side=unstaged",
            404,
            "unknown",
            Some("folder"),
            Some("missing/"),
        ),
    ];
    for (query, status, reason, subject, chip) in list_cases {
        assert_get_answer(
            addr,
            &format!("{base}{query}"),
            status,
            reason,
            subject,
            chip,
        )
        .await;
    }
}

#[tokio::test]
async fn plain_folder_routes_answer_with_reason_headers_full_sentences_and_name_chips() {
    let fx = boot_with_timings(None).await;
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("escape-dir")).unwrap();
    std::os::unix::fs::symlink(fx.outside.join("victim.txt"), fx.made.join("escape-file")).unwrap();

    // Listing a folder: staged side, empty dir, traversal, symlink, non-dir, missing.
    check_plain_folder_list_answers(fx.addr).await;

    // Diff route: traversal, missing, directory, symlink, marker, bad encoding.
    let diff_url = "/api/v1/sessions/made/files/diff";
    let diff_cases = [
        (
            json!({ "path": "../outside/victim.txt" }),
            400,
            "invalid",
            None,
            Some("../outside/victim.txt"),
        ),
        (
            json!({ "path": "missing.md" }),
            404,
            "unknown",
            Some("file"),
            Some("missing.md"),
        ),
        (
            json!({ "path": "data" }),
            422,
            "refused",
            None,
            Some("data/"),
        ),
        (
            json!({ "path": MARKER_FILE_NAME }),
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        ),
        (
            json!({ "path": "notes.md", "encoding": "bogus-enc" }),
            400,
            "invalid",
            None,
            Some("bogus-enc"),
        ),
    ];
    for (payload, status, reason, subject, chip) in diff_cases {
        assert_post_answer(fx.addr, diff_url, payload, status, reason, subject, chip).await;
    }
    let link_body = assert_post_answer(
        fx.addr,
        diff_url,
        json!({ "path": "escape-file" }),
        422,
        "refused",
        None,
        Some("escape-file"),
    )
    .await;
    assert!(
        link_body["message"]
            .as_str()
            .unwrap()
            .contains("does not follow links"),
        "{link_body}"
    );

    // Discard route with unreadable JSON body answers through DuxJson (`x-dux-reason: invalid`).
    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}/api/v1/sessions/made/changes/discard",
            fx.addr
        ))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("POST bad json");
    assert_eq!(resp.status().as_u16(), 400);
    assert_eq!(
        resp.headers()
            .get("x-dux-reason")
            .and_then(|v| v.to_str().ok()),
        Some("invalid")
    );
    let body: serde_json::Value = resp.json().await.expect("json error body");
    assert_answer_sentence(&body, "invalid", None);
}

#[tokio::test]
async fn plain_folder_routes_answer_400_invalid_for_malformed_queries_and_bodies() {
    let fx = boot_with_timings(None).await;

    // Folder-children listing with malformed/missing query answers 400 `x-dux-reason: invalid`.
    for bad_query in [
        "/api/v1/sessions/made/changes/children",
        "/api/v1/sessions/made/changes/children?dir=data",
    ] {
        let (status, reason, _, body) = get_answer(fx.addr, bad_query).await;
        assert_eq!(status, 400, "{bad_query}: {body}");
        assert_eq!(reason.as_deref(), Some("invalid"), "{bad_query}: {body}");
        assert_answer_sentence(&body, "invalid", None);
    }

    // File display (diff) and discard routes with malformed JSON bodies answer 400 `x-dux-reason: invalid`.
    for route in [
        "/api/v1/sessions/made/files/diff",
        "/api/v1/sessions/made/changes/discard",
    ] {
        for bad_body in ["{not json", "{}"] {
            let resp = reqwest::Client::new()
                .post(format!("http://{}{route}", fx.addr))
                .header("content-type", "application/json")
                .body(bad_body)
                .send()
                .await
                .expect("POST bad body");
            assert_eq!(resp.status().as_u16(), 400, "{route} {bad_body}");
            assert_eq!(
                resp.headers()
                    .get("x-dux-reason")
                    .and_then(|v| v.to_str().ok()),
                Some("invalid"),
                "{route} {bad_body}"
            );
            let body: serde_json::Value = resp.json().await.expect("json error body");
            assert_answer_sentence(&body, "invalid", None);
        }
    }
}

// Linux only: APFS, the macOS file system, refuses a name that is not UTF-8
// (EILSEQ), so this fixture cannot be built on a Mac.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn non_utf8_entries_are_listed_and_unexecutable_actions_are_refused() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fx = boot_with_timings(None).await;
    let bad_file = OsString::from_vec(b"bad\xffname.txt".to_vec());
    let bad_dir = OsString::from_vec(b"bad\xfedir".to_vec());
    std::fs::write(fx.made.join(&bad_file), "one\ntwo\n").unwrap();
    std::fs::create_dir(fx.made.join(&bad_dir)).unwrap();
    let lossy_file = bad_file.to_string_lossy().into_owned();
    let lossy_dir = bad_dir.to_string_lossy().into_owned();
    assert!(lossy_file.contains('\u{FFFD}'));
    assert!(lossy_dir.contains('\u{FFFD}'));

    let (refresh_status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/git/refresh-changes",
        json!({}),
    )
    .await;
    assert_eq!(refresh_status, 200);

    let (status, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{body}");
    let unstaged = body["unstaged"].as_array().expect("unstaged");
    assert_eq!(
        unstaged.len(),
        2,
        "folder with non-UTF-8 entries must never list empty: {body}"
    );
    let paths: Vec<&str> = unstaged
        .iter()
        .map(|row| row["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&lossy_file.as_str()), "{paths:?}");
    assert!(paths.contains(&lossy_dir.as_str()), "{paths:?}");

    // Expanding the non-UTF-8 folder is refused with a sentence naming it.
    let encoded_dir: String = lossy_dir
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                char::from(b).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect();
    let (status, reason, _, body) = get_answer(
        fx.addr,
        &format!("/api/v1/sessions/made/changes/children?dir={encoded_dir}&side=unstaged"),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_answer_sentence(&body, "refused", Some(&lossy_dir));

    // Reading the non-UTF-8 file for display is refused with a sentence naming it.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/diff",
        json!({ "path": lossy_file }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_answer_sentence(&body, "refused", Some(&lossy_file));

    // Discarding the non-UTF-8 file by its lossy name is refused with a sentence naming it.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/changes/discard",
        json!({ "path": lossy_file }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_answer_sentence(&body, "refused", Some(&lossy_file));
    assert!(fx.made.join(&bad_file).exists());

    // Reading the non-UTF-8 file through `/files/read` also answers by the server's answer scheme.
    let (status, reason, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/read",
        json!({ "path": lossy_file }),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_answer_sentence(&body, "refused", Some(&lossy_file));
}

// Linux only, for the reason `non_utf8_entries_are_listed_and_unexecutable_actions_are_refused`
// gives.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn colliding_non_utf8_names_are_listed_distinctly_and_refused_on_actions() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fx = boot_with_timings(None).await;
    let dup_a = OsString::from_vec(b"dup\x80.txt".to_vec());
    let dup_b = OsString::from_vec(b"dup\x81.txt".to_vec());
    std::fs::write(fx.made.join(&dup_a), "alpha\n").unwrap();
    std::fs::write(fx.made.join(&dup_b), "beta\n").unwrap();
    let (refresh_status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/git/refresh-changes",
        json!({}),
    )
    .await;
    assert_eq!(refresh_status, 200);

    let (status, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{body}");
    let dup_rows: Vec<&serde_json::Value> = body["unstaged"]
        .as_array()
        .expect("unstaged")
        .iter()
        .filter(|row| {
            row["path"].as_str().is_some_and(|p| {
                p.starts_with("dup")
                    && std::path::Path::new(p)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
            })
        })
        .collect();
    assert_eq!(
        dup_rows.len(),
        2,
        "both colliding names must be listed: {body}"
    );
    let path_a = dup_rows[0]["path"].as_str().unwrap();
    let path_b = dup_rows[1]["path"].as_str().unwrap();
    assert_ne!(
        path_a, path_b,
        "colliding non-UTF-8 names must be shown distinctly so they can be told apart: {dup_rows:?}"
    );
    assert_eq!(dup_rows[0]["non_utf8_name"], true, "{dup_rows:?}");
    assert_eq!(dup_rows[1]["non_utf8_name"], true, "{dup_rows:?}");

    for shown in [path_a, path_b] {
        for route in [
            "/api/v1/sessions/made/files/read",
            "/api/v1/sessions/made/files/diff",
            "/api/v1/sessions/made/changes/discard",
        ] {
            let (status, reason, _, body) =
                post_answer(fx.addr, route, json!({ "path": shown })).await;
            assert_eq!(status, 422, "{route} for {shown}: {body}");
            assert_eq!(reason.as_deref(), Some("refused"), "{route} for {shown}");
            assert_answer_sentence(&body, "refused", Some(shown));
        }
    }
    assert!(fx.made.join(&dup_a).exists());
    assert!(fx.made.join(&dup_b).exists());
}

#[tokio::test]
async fn symlinks_are_listed_without_line_counts_refused_on_open_and_unlinked_on_discard() {
    let fx = boot_with_timings(None).await;
    std::fs::create_dir(fx.made.join("data")).unwrap();
    std::fs::write(fx.made.join("data/inside.txt"), "inside\n").unwrap();
    std::os::unix::fs::symlink(fx.outside.join("victim.txt"), fx.made.join("link-file")).unwrap();
    std::os::unix::fs::symlink(&fx.outside, fx.made.join("link-dir")).unwrap();
    std::os::unix::fs::symlink(fx.made.join("data"), fx.made.join("link-data")).unwrap();

    let (refresh_status, _, _, _) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/git/refresh-changes",
        json!({}),
    )
    .await;
    assert_eq!(refresh_status, 200);

    let (status, body) = get_json(fx.addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{body}");
    let unstaged = body["unstaged"].as_array().expect("unstaged");
    for name in ["link-data", "link-dir", "link-file"] {
        let row = unstaged
            .iter()
            .find(|r| r["path"] == name)
            .unwrap_or_else(|| panic!("expected {name} in {body}"));
        assert_eq!(row["kind"], "symlink", "{name}: {row}");
        assert_eq!(row["additions"], 0, "link must show no line count: {row}");
        assert_eq!(row["deletions"], 0, "{row}");
        assert_eq!(row["binary"], false, "{row}");

        let (diff_status, reason, _, diff_body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/files/diff",
            json!({ "path": name }),
        )
        .await;
        assert_eq!(diff_status, 422, "{name}: {diff_body}");
        assert_eq!(reason.as_deref(), Some("refused"), "{name}: {diff_body}");
        assert_answer_sentence(&diff_body, "refused", Some(name));
        assert!(
            diff_body["message"]
                .as_str()
                .unwrap()
                .contains("does not follow links in this list"),
            "{name}: {diff_body}"
        );
    }

    // Discarding each link removes ONLY the link itself, never what it points at.
    for name in ["link-file", "link-dir", "link-data"] {
        let (status, _, _, body) = post_answer(
            fx.addr,
            "/api/v1/sessions/made/changes/discard",
            json!({ "path": name }),
        )
        .await;
        assert_eq!(status, 200, "discard {name}: {body}");
        assert!(
            std::fs::symlink_metadata(fx.made.join(name)).is_err(),
            "{name} should be removed"
        );
    }
    assert!(
        fx.outside.join("victim.txt").exists(),
        "outside target must survive link discard"
    );
    assert!(fx.outside.exists(), "outside dir must survive link discard");
    assert!(
        fx.made.join("data/inside.txt").exists(),
        "in-folder target must survive link discard"
    );
}

#[tokio::test]
async fn configured_line_count_max_bytes_skips_oversized_files_at_root_and_in_subfolders() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path();
    let paths = paths_in(root);
    let made = dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made")
        .expect("create made");
    std::fs::create_dir(made.path.join("sub")).unwrap();
    std::fs::write(made.path.join("small.txt"), "a\nb\nc\n").unwrap();
    std::fs::write(made.path.join("big.txt"), "line\n".repeat(20)).unwrap();
    std::fs::write(made.path.join("sub/small.txt"), "x\ny\n").unwrap();
    std::fs::write(made.path.join("sub/big.txt"), "line\n".repeat(20)).unwrap();

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    store
        .create_session(&standalone_session(
            "made",
            dux_core::model::FolderWorkspace {
                folder_path: made.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(made.identity),
            },
        ))
        .expect("create made");
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.server.plain_folder_line_count_max_bytes = 32;
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let view = get_json(addr, "/api/v1/sessions/made").await.1;
        if view["workspace"]["repo_status"] == "no_repo" {
            break;
        }
        assert!(Instant::now() < deadline, "probe never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (status, root_body) = get_json(addr, "/api/v1/sessions/made/changes").await;
    assert_eq!(status, 200, "{root_body}");
    let unstaged = root_body["unstaged"].as_array().unwrap();
    let root_small = unstaged.iter().find(|r| r["path"] == "small.txt").unwrap();
    let root_big = unstaged.iter().find(|r| r["path"] == "big.txt").unwrap();
    assert_eq!(root_small["additions"], 3);
    assert_eq!(root_big["additions"], 0);
    assert_eq!(root_big["binary"], false);

    let (status, sub_body) = get_json(
        addr,
        "/api/v1/sessions/made/changes/children?dir=sub&side=unstaged",
    )
    .await;
    assert_eq!(status, 200, "{sub_body}");
    let children = sub_body["children"].as_array().unwrap();
    let sub_small = children
        .iter()
        .find(|r| r["path"] == "sub/small.txt")
        .unwrap();
    let sub_big = children
        .iter()
        .find(|r| r["path"] == "sub/big.txt")
        .unwrap();
    assert_eq!(sub_small["additions"], 2);
    assert_eq!(sub_big["additions"], 0);
    assert_eq!(sub_big["binary"], false);
}

#[tokio::test]
async fn editor_write_routes_refuse_touching_dux_mark_in_created_folder() {
    let fx = boot_with_timings(None).await;
    let marker_path = fx.made.join(MARKER_FILE_NAME);
    let marker_before = std::fs::read(&marker_path).unwrap();
    std::fs::write(fx.made.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(".", fx.made.join("self")).unwrap();
    let hardlink = fx.made.join("my-hardlink.txt");
    std::fs::hard_link(&marker_path, &hardlink).unwrap();

    // 1. Overwrite via `/files/write` (direct, via symlink to root, and via hard link to the mark).
    for path in [
        MARKER_FILE_NAME.to_string(),
        format!("self/{MARKER_FILE_NAME}"),
        "my-hardlink.txt".to_string(),
    ] {
        let expected_chip = if path == "my-hardlink.txt" {
            "my-hardlink.txt"
        } else {
            MARKER_FILE_NAME
        };
        let body = assert_post_answer(
            fx.addr,
            "/api/v1/sessions/made/files/write",
            json!({ "path": path, "content": "overwritten\n" }),
            422,
            "refused",
            None,
            Some(expected_chip),
        )
        .await;
        if path == "my-hardlink.txt" {
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("is the same file as")),
                "hardlink overwrite refusal should say it is the same file as the mark: {body}"
            );
        }
        assert_eq!(std::fs::read(&marker_path).unwrap(), marker_before);
    }

    // 2. Replace via `/files/create-file` (direct and via symlink to root).
    for path in [
        MARKER_FILE_NAME.to_string(),
        format!("self/{MARKER_FILE_NAME}"),
    ] {
        assert_post_answer(
            fx.addr,
            "/api/v1/sessions/made/files/create-file",
            json!({ "path": path }),
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        )
        .await;
        assert_eq!(std::fs::read(&marker_path).unwrap(), marker_before);
    }

    // 3. Replace via `/files/create-dir` (direct, nested under mark, and via symlink to root).
    for path in [
        MARKER_FILE_NAME.to_string(),
        format!("{MARKER_FILE_NAME}/child"),
        format!("self/{MARKER_FILE_NAME}"),
    ] {
        assert_post_answer(
            fx.addr,
            "/api/v1/sessions/made/files/create-dir",
            json!({ "path": path }),
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        )
        .await;
        assert_eq!(std::fs::read(&marker_path).unwrap(), marker_before);
    }

    // 4. Rename/move from or onto the mark via `/files/rename`.
    assert_editor_rename_and_delete_refuse_mark(fx.addr, &fx.made, &marker_path, &marker_before)
        .await;

    // Distinct hard links, subfolder files, and user-chosen folders stay editable.
    assert_user_owned_marker_like_files_remain_editable(&fx, &marker_path, &marker_before).await;
}

async fn assert_editor_rename_and_delete_refuse_mark(
    addr: SocketAddr,
    made: &std::path::Path,
    marker_path: &std::path::Path,
    marker_before: &[u8],
) {
    for payload in [
        json!({ "from": MARKER_FILE_NAME, "to": "moved.txt" }),
        json!({ "from": format!("self/{MARKER_FILE_NAME}"), "to": "moved.txt" }),
        json!({ "from": "notes.md", "to": MARKER_FILE_NAME }),
        json!({ "from": "notes.md", "to": format!("self/{MARKER_FILE_NAME}") }),
    ] {
        assert_post_answer(
            addr,
            "/api/v1/sessions/made/files/rename",
            payload,
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        )
        .await;
        assert_eq!(
            std::fs::read(marker_path).expect("read marker after rename"),
            marker_before
        );
        assert!(made.join("notes.md").exists());
        assert!(!made.join("moved.txt").exists());
    }

    for path in [
        MARKER_FILE_NAME.to_string(),
        format!("self/{MARKER_FILE_NAME}"),
    ] {
        assert_post_answer(
            addr,
            "/api/v1/sessions/made/files/delete",
            json!({ "path": path }),
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        )
        .await;
        assert_eq!(
            std::fs::read(marker_path).expect("read marker after delete"),
            marker_before
        );
    }
}

async fn assert_user_owned_marker_like_files_remain_editable(
    fx: &Fixture,
    marker_path: &std::path::Path,
    marker_before: &[u8],
) {
    // Renaming and deleting the user's distinct hard link succeed while keeping dux's mark intact.
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/rename",
        json!({ "from": "my-hardlink.txt", "to": "my-hardlink-2.txt" }),
    )
    .await;
    assert_eq!(status, 200, "rename distinct hard link: {body}");
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/delete",
        json!({ "path": "my-hardlink-2.txt" }),
    )
    .await;
    assert_eq!(status, 200, "delete distinct hard link: {body}");
    assert_eq!(
        std::fs::read(marker_path).expect("read marker after hardlink"),
        marker_before
    );

    // A person's own `.dux-agent-folder` inside a subfolder or inside a user-chosen folder stays editable.
    std::fs::create_dir(fx.made.join("sub")).expect("create sub");
    let sub_mark = format!("sub/{MARKER_FILE_NAME}");
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/create-file",
        json!({ "path": sub_mark }),
    )
    .await;
    assert_eq!(status, 200, "create subfolder file: {body}");
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/made/files/delete",
        json!({ "path": sub_mark }),
    )
    .await;
    assert_eq!(status, 200, "delete subfolder file: {body}");

    std::fs::write(fx.chosen.join(MARKER_FILE_NAME), "user file\n")
        .expect("write user-chosen marker");
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/chosen/files/write",
        json!({ "path": MARKER_FILE_NAME, "content": "edited\n" }),
    )
    .await;
    assert_eq!(status, 200, "chosen folder file stays writable: {body}");
    let (status, _, _, body) = post_answer(
        fx.addr,
        "/api/v1/sessions/chosen/files/delete",
        json!({ "path": MARKER_FILE_NAME }),
    )
    .await;
    assert_eq!(status, 200, "chosen folder file stays deletable: {body}");
}

#[tokio::test]
async fn editor_write_routes_through_other_roots_refuse_touching_dux_mark() {
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    let paths = paths_in(&root);
    let created =
        dux_core::agent_folders::create_agent_folder(&root.join("agents"), "made").expect("create");
    let marker_path = created.path.join(MARKER_FILE_NAME);
    let marker_before = std::fs::read(&marker_path).unwrap();
    std::fs::write(created.path.join("notes.md"), "hello\n").unwrap();
    std::os::unix::fs::symlink(&created.path, root.join("link-to-made")).unwrap();
    std::fs::hard_link(&marker_path, root.join("hardlink-outside.txt")).unwrap();

    let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
    store
        .upsert_project(&dux_core::config::ProjectConfig {
            id: "p1".to_string(),
            path: root.to_string_lossy().into_owned(),
            name: Some("p1".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .expect("upsert project");
    store
        .create_session(&standalone_session(
            "made",
            dux_core::model::FolderWorkspace {
                folder_path: created.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            },
        ))
        .expect("create made");
    store
        .create_session(&standalone_session(
            "parent",
            dux_core::model::FolderWorkspace::chosen(root.to_string_lossy().into_owned()),
        ))
        .expect("create parent");
    drop(store);

    let mut engine = bootstrap_engine(&paths).expect("bootstrap");
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let (handle, _join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let app = build_app(
        handle,
        Router::<AppState>::new(),
        RouterParams::plain_http(),
    );
    let addr = serve_on_loopback(app).await;

    let term_resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/v1/projects/p1/terminals"))
        .send()
        .await
        .expect("create project terminal");
    assert_eq!(term_resp.status().as_u16(), 201);
    let term_body: serde_json::Value = term_resp.json().await.expect("terminal json");
    let tid = term_body["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_string();

    let mark_rel = format!("agents/made/{MARKER_FILE_NAME}");
    let link_mark_rel = format!("link-to-made/{MARKER_FILE_NAME}");

    let ctx = MarkerCheckContext {
        mark_rel: &mark_rel,
        link_mark_rel: &link_mark_rel,
        marker_path: &marker_path,
        marker_before: &marker_before,
        created_path: &created.path,
        root: &root,
    };
    for prefix in [
        format!("/api/v1/projects/p1/terminals/{tid}/files"),
        "/api/v1/sessions/parent/files".to_string(),
    ] {
        assert_other_root_refuses_marker_writes(addr, &prefix, &ctx).await;
    }

    // Deleting the distinct hard link outside the folder still works and keeps dux's mark intact.
    let (status, _, _, body) = post_answer(
        addr,
        &format!("/api/v1/projects/p1/terminals/{tid}/files/delete"),
        json!({ "path": "hardlink-outside.txt" }),
    )
    .await;
    assert_eq!(status, 200, "delete outside hardlink: {body}");
    assert!(std::fs::symlink_metadata(root.join("hardlink-outside.txt")).is_err());
    assert_eq!(std::fs::read(&marker_path).unwrap(), marker_before);
}

struct MarkerCheckContext<'a> {
    mark_rel: &'a str,
    link_mark_rel: &'a str,
    marker_path: &'a std::path::Path,
    marker_before: &'a [u8],
    created_path: &'a std::path::Path,
    root: &'a std::path::Path,
}

async fn assert_other_root_refuses_marker_writes(
    addr: SocketAddr,
    prefix: &str,
    ctx: &MarkerCheckContext<'_>,
) {
    // 1. Overwrite via `/files/write` (direct, via symlinked parent, and via hard link outside).
    for (path, expected_chip) in [
        (ctx.mark_rel, MARKER_FILE_NAME),
        (ctx.link_mark_rel, MARKER_FILE_NAME),
        ("hardlink-outside.txt", "hardlink-outside.txt"),
    ] {
        let body = assert_post_answer(
            addr,
            &format!("{prefix}/write"),
            json!({ "path": path, "content": "overwritten\n" }),
            422,
            "refused",
            None,
            Some(expected_chip),
        )
        .await;
        if path == "hardlink-outside.txt" {
            assert!(
                body["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("is the same file as")),
                "{prefix} hardlink overwrite: {body}"
            );
        }
        assert_eq!(
            std::fs::read(ctx.marker_path).expect("marker readable"),
            ctx.marker_before
        );
    }

    // 2. Replace via `/files/create-file` and `/files/create-dir`.
    let nested = format!("{}/child", ctx.mark_rel);
    for (route, paths) in [
        ("create-file", vec![ctx.mark_rel, ctx.link_mark_rel]),
        (
            "create-dir",
            vec![ctx.mark_rel, nested.as_str(), ctx.link_mark_rel],
        ),
        ("delete", vec![ctx.mark_rel, ctx.link_mark_rel]),
    ] {
        for path in paths {
            assert_post_answer(
                addr,
                &format!("{prefix}/{route}"),
                json!({ "path": path }),
                422,
                "refused",
                None,
                Some(MARKER_FILE_NAME),
            )
            .await;
            assert_eq!(
                std::fs::read(ctx.marker_path).expect("marker readable"),
                ctx.marker_before
            );
        }
    }

    // 3. Rename/move from or onto the mark via `/files/rename`.
    for payload in [
        json!({ "from": ctx.mark_rel, "to": "moved.txt" }),
        json!({ "from": ctx.link_mark_rel, "to": "moved.txt" }),
        json!({ "from": "agents/made/notes.md", "to": ctx.mark_rel }),
        json!({ "from": "agents/made/notes.md", "to": ctx.link_mark_rel }),
    ] {
        assert_post_answer(
            addr,
            &format!("{prefix}/rename"),
            payload,
            422,
            "refused",
            None,
            Some(MARKER_FILE_NAME),
        )
        .await;
        assert_eq!(
            std::fs::read(ctx.marker_path).expect("marker readable"),
            ctx.marker_before
        );
        assert!(ctx.created_path.join("notes.md").exists());
        assert!(!ctx.root.join("moved.txt").exists());
    }
}
