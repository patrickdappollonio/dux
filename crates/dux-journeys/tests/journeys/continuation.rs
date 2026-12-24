//! What dux keeps when it stops and starts again on the same data, and what it
//! lets go of: a workspace set up the way a person sets one up, then dux quit
//! with Ctrl-C twice (auto-reopen off, then on) and, later, killed outright,
//! each time started again behind the same port and the same files, and looked
//! at thing by thing.

use std::collections::BTreeMap;
use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

use dux_journeys::api::{DEMO_REPO, create_agent, session_id};
use dux_journeys::dux::Stop;
use dux_journeys::{Client, Dux, DuxOptions, Response, eventually, journey};

/// The second seeded repository, the second project.
const DEMO_WEB_REPO: &str = "/repos/demo-web";

/// A folder the person made for a standalone agent; dux only runs in it.
const NOTES_FOLDER: &str = "/root/notes";

/// Where dux puts the working copies of the demo-api project's agents.
const DEMO_API_WORKTREES: &str = "/data/dux/worktrees/demo-api";

/// The program every provider the journey uses runs.
const FAKE_AGENT: &str = "/usr/local/bin/fake-agent";

/// The argument the fake provider resumes with, so a reopened tab's command
/// line shows it was given the resume slot.
const RESUME_ARG: &str = "continue-here";

/// What a tab reads as on its last run when nothing went wrong.
const CLEAN_LAST_RUN: &str = "failed=false, verdict=unset";

/// The providers the journey's hook sets up: the seeded `fake` given a resume
/// argument and the `quiet` one added beside it.
const PROVIDERS: [&str; 2] = ["fake", "quiet"];

/// Everything dux should keep, by name: what a person would point at, and what
/// it read as.
type Kept = BTreeMap<String, String>;

/// Whether a tab has a program running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Process {
    Running,
    Dormant,
}

/// The ids the journey made, to act on them and to say what it expects.
struct Workspace {
    demo_api: String,
    alpha: String,
    bravo: String,
    charlie: String,
    notes: String,
    scratch: String,
    scratch_folder: String,
    /// alpha's tabs in the order they were made, the first tab first.
    alpha_tabs: Vec<String>,
}

impl Workspace {
    /// alpha's tabs in the order the person put them.
    fn alpha_order(&self) -> [&str; 3] {
        [
            &self.alpha_tabs[2],
            &self.alpha_tabs[0],
            &self.alpha_tabs[1],
        ]
    }
}

/// Fail with `what` and the response unless it is a 2xx.
fn ok(response: &Response, what: &str) {
    assert!(
        (200..300).contains(&response.status),
        "{what}: {}",
        response.describe()
    );
}

/// A JSON value the way a person reads it: a string bare, nothing as `unset`, an
/// object as `name=value` pairs and a list as its items, in order.
fn plain(value: &Value) -> String {
    match value {
        Value::Null => "unset".to_string(),
        Value::String(text) => text.clone(),
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| format!("{name}={}", plain(value)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(items) => items.iter().map(plain).collect::<Vec<_>>().join("; "),
        other => other.to_string(),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

async fn send(client: &Client, method: Method, path: &str, body: &Value, what: &str) -> Value {
    let response = client.send(method, path, Some(body)).await;
    ok(&response, what);
    response.json_or_null()
}

async fn post(client: &Client, path: &str, body: &Value, what: &str) -> Value {
    send(client, Method::POST, path, body, what).await
}

async fn sessions(client: &Client) -> Vec<Value> {
    let response = client.get("/api/v1/sessions").await;
    ok(&response, "listing agents");
    list(&response.json()).to_vec()
}

fn by_title<'a>(sessions: &'a [Value], title: &str) -> &'a Value {
    sessions
        .iter()
        .find(|s| text(&s["title"]) == title)
        .unwrap_or_else(|| panic!("there is no agent {title} among {sessions:?}"))
}

async fn first_tab(client: &Client, title: &str) -> String {
    text(&by_title(&sessions(client).await, title)["slot_tab_id"]).to_string()
}

async fn bootstrap(client: &Client) -> Value {
    let response = client.get("/api/v1/bootstrap").await;
    ok(&response, "reading the settings");
    response.json()
}

/// A standalone agent made through `body`, once it has a tab.
async fn create_standalone(client: &Client, body: &Value) -> Value {
    let name = text(&body["name"]).to_string();
    post(
        client,
        "/api/v1/sessions",
        body,
        &format!("creating {name}"),
    )
    .await;
    eventually(
        &format!("the agent {name} to appear with a tab"),
        Duration::from_secs(90),
        || async {
            sessions(client)
                .await
                .into_iter()
                .find(|s| text(&s["title"]) == name && !list(&s["tabs"]).is_empty())
        },
    )
    .await
}

/// Wait until the tab `tab` of `agent` has a running program, or has none.
async fn wait_for_tab(client: &Client, agent: &str, tab: &str, process: Process) {
    let running = process == Process::Running;
    eventually(
        &format!("{agent}'s tab {tab} to be {process:?}"),
        Duration::from_secs(30),
        || async {
            let all = sessions(client).await;
            list(&by_title(&all, agent)["tabs"])
                .iter()
                .any(|t| text(&t["id"]) == tab && t["has_live_process"].as_bool() == Some(running))
                .then_some(())
        },
    )
    .await;
}

/// The person's claim of the link hint: whether it may show.
async fn claim_hint(client: &Client, what: &str) -> Value {
    post(
        client,
        "/api/v1/hints/claim",
        &json!({ "hint": "link_forward" }),
        what,
    )
    .await["show"]
        .clone()
}

/// The changed files the agent's Changes pane lists, read afresh.
async fn changes(client: &Client, id: &str) -> String {
    let response = client
        .post_empty(&format!("/api/v1/sessions/{id}/git/refresh-changes"))
        .await;
    ok(&response, "refreshing an agent's changes");
    let response = client.get(&format!("/api/v1/sessions/{id}/changes")).await;
    ok(&response, "listing an agent's changes");
    let body = response.json();
    let side = |name: &str| {
        list(&body[name])
            .iter()
            .map(|f| format!("{} {}", text(&f["status"]), text(&f["path"])))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("staged: {}; unstaged: {}", side("staged"), side("unstaged"))
}

/// The projects, their order and each one's settings, into `kept`; returns
/// their names by id.
async fn observe_projects(client: &Client, kept: &mut Kept) -> BTreeMap<String, String> {
    let response = client.get("/api/v1/projects").await;
    ok(&response, "listing projects");
    let projects = response.json();
    kept.insert(
        "projects, in order".into(),
        list(&projects)
            .iter()
            .map(|p| text(&p["name"]))
            .collect::<Vec<_>>()
            .join(", "),
    );
    for project in list(&projects) {
        let name = text(&project["name"]);
        for (what, field) in [
            ("folder", "path"),
            ("default provider", "explicit_default_provider"),
            ("auto-reopen", "auto_reopen_agents"),
            ("startup command", "startup_command"),
            ("environment", "env"),
            ("leading branch", "leading_branch"),
        ] {
            kept.insert(format!("project {name}: {what}"), plain(&project[field]));
        }
    }
    list(&projects)
        .iter()
        .map(|p| (text(&p["id"]).to_string(), text(&p["name"]).to_string()))
        .collect()
}

/// One agent's tabs, settings, folder and what is in it, into `kept`.
async fn observe_agent(
    dux: &Dux,
    client: &Client,
    agent: &Value,
    projects: &BTreeMap<String, String>,
    kept: &mut Kept,
) {
    let title = text(&agent["title"]);
    let tabs = list(&agent["tabs"])
        .iter()
        .map(|t| format!("{} on {}", text(&t["id"]), text(&t["provider"])))
        .collect::<Vec<_>>()
        .join(", ");
    kept.insert(format!("agent {title}: tabs, in order"), tabs);
    for (what, field) in [
        ("first tab", "slot_tab_id"),
        ("focused tab", "last_focused_tab"),
        ("provider", "provider"),
        ("auto-reopen", "auto_reopen_enabled"),
    ] {
        kept.insert(format!("agent {title}: {what}"), plain(&agent[field]));
    }
    let workspace = &agent["workspace"];
    if text(&workspace["kind"]) == "managed" {
        let folder = text(&workspace["worktree_path"]);
        let project = projects
            .get(text(&workspace["project_id"]))
            .map_or("an unknown project", String::as_str);
        let branch = text(&workspace["branch_name"]);
        kept.insert(
            format!("agent {title}: working copy"),
            format!("of {project}, branch {branch}, at {folder}"),
        );
        let changed = changes(client, text(&agent["id"])).await;
        kept.insert(format!("agent {title}: changes"), changed);
        let commits = dux
            .exec(&format!(
                "git -C {folder} log --format=%s refs/heads/main..HEAD"
            ))
            .await;
        kept.insert(
            format!("agent {title}: commits of its own"),
            commits.output().trim().replace('\n', ", "),
        );
    } else {
        let folder = text(&workspace["folder_path"]);
        let made_by = if workspace["created_by_dux"].as_bool() == Some(true) {
            "made by dux"
        } else {
            "chosen by the person"
        };
        kept.insert(
            format!("agent {title}: folder"),
            format!("{} at {folder}, {made_by}", text(&workspace["kind"])),
        );
        let files = dux.exec(&format!("ls -A1 {folder}")).await;
        kept.insert(
            format!("agent {title}: files in its folder"),
            files.output().trim().replace('\n', ", "),
        );
    }
}

/// Everything about the workspace dux should keep across a restart, read from
/// dux and from the disk it works on.
async fn observe(dux: &Dux, client: &Client) -> Kept {
    let mut kept = Kept::new();
    let projects = observe_projects(client, &mut kept).await;
    let agents = sessions(client).await;
    kept.insert(
        "agents, in order".into(),
        agents
            .iter()
            .map(|s| text(&s["title"]))
            .collect::<Vec<_>>()
            .join(", "),
    );
    for agent in &agents {
        observe_agent(dux, client, agent, &projects, &mut kept).await;
    }
    observe_settings(client, &mut kept).await;
    observe_providers(dux, &mut kept).await;
    kept
}

/// The settings the journey changes, and the ones it leaves, into `kept`.
async fn observe_settings(client: &Client, kept: &mut Kept) {
    let settings = bootstrap(client).await;
    for key in [
        "auto_reopen_agents",
        "copy_on_select",
        "terminal_font_size",
        "always_show_tab_strip",
        "hint_toast_limit",
        "randomize_agent_names_by_default",
        "agent_sort",
        "global_default_provider",
        "title",
        "favicon",
        "macros",
        "global_env",
        "pending_first_load",
    ] {
        kept.insert(format!("setting {key}"), plain(&settings[key]));
    }
}

/// The providers the journey adds or edits, as `dux providers show` prints
/// them, into `kept`.
async fn observe_providers(dux: &Dux, kept: &mut Kept) {
    for name in PROVIDERS {
        let shown = dux.exec_ok(&format!("dux providers show {name}")).await;
        let field = |label: &str| {
            shown
                .lines()
                .find_map(|line| line.strip_prefix(label))
                .map_or("none", str::trim)
                .to_string()
        };
        kept.insert(format!("provider {name}: command"), field("command:"));
        kept.insert(
            format!("provider {name}: resume arguments"),
            field("resume_args:"),
        );
    }
}

/// Fail naming every entry of `expected` that `kept` does not hold, so a setup
/// step that did nothing cannot pass as kept.
fn assert_holds(kept: &Kept, expected: &[(&str, String)]) {
    let wrong: Vec<String> = expected
        .iter()
        .filter(|(what, value)| kept.get(*what) != Some(value))
        .map(|(what, value)| {
            format!(
                "{what}: expected {value}, found {}",
                kept.get(*what).map_or("nothing", String::as_str)
            )
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "the workspace was not set up as the journey asked:\n  {}",
        wrong.join("\n  ")
    );
}

/// Fail naming everything that changed between `before` and `after`.
fn assert_kept(before: &Kept, after: &Kept, how: &str) {
    let mut lost = Vec::new();
    for (what, was) in before {
        match after.get(what) {
            Some(now) if now == was => {}
            Some(now) => lost.push(format!("{what}: was {was}, is now {now}")),
            None => lost.push(format!("{what}: was {was}, is now gone")),
        }
    }
    for (what, now) in after {
        if !before.contains_key(what) {
            lost.push(format!("{what}: was not there, is now {now}"));
        }
    }
    assert!(
        lost.is_empty(),
        "after {how} and a new start, dux did not keep the workspace as it was:\n  {}",
        lost.join("\n  ")
    );
}

/// The programs the running dux started (its tabs' programs and its terminals'
/// shells), as `(pid, command line)`.
async fn programs(dux: &Dux) -> Vec<(String, String)> {
    let pid = dux.dux_pid().await.expect("dux is running");
    let listing = dux.exec_ok(&format!("ps -o pid=,args= --ppid {pid}")).await;
    listing
        .lines()
        .filter_map(|line| {
            let (pid, args) = line.trim().split_once(' ')?;
            Some((pid.to_string(), args.trim().to_string()))
        })
        .collect()
}

/// Fail naming every one of `programs` that is still running.
async fn assert_ended(dux: &Dux, programs: &[(String, String)], how: &str) {
    let mut left = Vec::new();
    for (pid, args) in programs {
        let now = dux.exec(&format!("ps -o args= -p {pid}")).await;
        if now.stdout.trim() == args {
            left.push(format!("{pid} {args}"));
        }
    }
    assert!(
        left.is_empty(),
        "after {how}, programs the old dux started are still running: {}",
        left.join(", ")
    );
}

/// Fail unless dux shows no terminal anywhere: in the list, under an agent or
/// under a project.
async fn assert_no_terminals(client: &Client, how: &str) {
    let response = client.get("/api/v1/workspace").await;
    ok(&response, "reading the workspace");
    let workspace = response.json();
    assert!(
        list(&workspace["terminals"]).is_empty(),
        "terminals are not kept, yet after {how} dux lists {}",
        workspace["terminals"]
    );
    for agent in sessions(client).await {
        assert!(
            list(&agent["terminals"]).is_empty(),
            "after {how} the agent {} still lists terminals: {}",
            agent["title"],
            agent["terminals"]
        );
    }
    for project in list(&client.get("/api/v1/projects").await.json()) {
        assert!(
            list(&project["terminals"]).is_empty(),
            "after {how} the project {} still lists terminals: {}",
            project["name"],
            project["terminals"]
        );
    }
}

/// Every tab of every agent in the list's order, as `(agent, tab, running,
/// last run)`.
async fn tab_states(client: &Client) -> Vec<(String, String, bool, String)> {
    let mut states = Vec::new();
    for agent in sessions(client).await {
        for tab in list(&agent["tabs"]) {
            states.push((
                text(&agent["title"]).to_string(),
                text(&tab["id"]).to_string(),
                tab["has_live_process"].as_bool() == Some(true),
                format!(
                    "failed={}, verdict={}",
                    tab["last_run_failed"],
                    plain(&tab["last_run_verdict"])
                ),
            ));
        }
    }
    states
}

/// End the running dux with `stop`, let the restart loop start it again on the
/// same data, and wait until it lists its five agents again.
async fn stop_and_start_again(dux: &Dux, client: &Client, stop: Stop) {
    dux.restart_process_by(stop).await;
    eventually(
        "the new dux to list its agents",
        Duration::from_secs(30),
        || async { (sessions(client).await.len() == 5).then_some(()) },
    )
    .await;
}

/// Add the repository at `path` as the project `name`; returns its id.
async fn add_project(client: &Client, path: &str, name: &str) -> String {
    let added = post(
        client,
        "/api/v1/projects",
        &json!({ "path": path, "name": name }),
        &format!("adding {name}"),
    )
    .await;
    text(&added["id"]).to_string()
}

/// Two projects, both on the fake provider and demo-web first and kept from
/// reopening its agents; returns their ids. What the projects read as before
/// the journey sets them up goes into `baseline`.
async fn add_projects(client: &Client, baseline: &mut Kept) -> (String, String) {
    let demo_api = add_project(client, DEMO_REPO, "demo-api").await;
    let demo_web = add_project(client, DEMO_WEB_REPO, "demo-web").await;
    observe_projects(client, baseline).await;
    send(
        client,
        Method::PATCH,
        &format!("/api/v1/projects/{demo_api}"),
        &json!({ "provider": "fake" }),
        "pointing demo-api at the fake provider",
    )
    .await;
    send(
        client,
        Method::PATCH,
        &format!("/api/v1/projects/{demo_web}"),
        &json!({ "provider": "fake", "auto_reopen_agents": false }),
        "setting demo-web up",
    )
    .await;
    post(
        client,
        "/api/v1/projects/reorder",
        &json!({ "project_ids": [demo_web, demo_api] }),
        "putting demo-web first",
    )
    .await;
    (demo_api, demo_web)
}

/// The five agents, each set up the way the journey describes.
async fn add_agents(dux: &Dux, client: &Client, baseline: &mut Kept) -> Workspace {
    let (demo_api, demo_web) = add_projects(client, baseline).await;
    let alpha = session_id(&create_agent(client, &demo_api, "alpha").await);
    let bravo = session_id(&create_agent(client, &demo_api, "bravo").await);
    let charlie = session_id(&create_agent(client, &demo_web, "charlie").await);
    dux.exec_ok(&format!(
        "mkdir -p {NOTES_FOLDER} && printf '# Notes\\n' > {NOTES_FOLDER}/NOTES.md"
    ))
    .await;
    let notes = create_standalone(
        client,
        &json!({ "kind": "standalone", "folder": NOTES_FOLDER, "name": "notes", "provider": "fake" }),
    )
    .await;
    let scratch = create_standalone(
        client,
        &json!({ "kind": "standalone_new_folder", "name": "scratch", "provider": "fake" }),
    )
    .await;
    let scratch_folder = text(&scratch["workspace"]["folder_path"]).to_string();
    dux.exec_ok(&format!("printf 'draft\\n' > {scratch_folder}/draft.txt"))
        .await;
    Workspace {
        demo_api,
        alpha_tabs: vec![first_tab(client, "alpha").await],
        alpha,
        bravo,
        charlie,
        notes: session_id(&notes),
        scratch: session_id(&scratch),
        scratch_folder,
    }
}

/// What the person changes on the projects and agents once they exist: a
/// startup command (set now, so the creates above ran none), a rename, an agent
/// kept from reopening, alpha's tabs, and the agents' order.
async fn arrange(client: &Client, ws: &mut Workspace) {
    let (demo_api, alpha) = (&ws.demo_api, &ws.alpha);
    send(
        client,
        Method::PATCH,
        &format!("/api/v1/projects/{demo_api}"),
        &json!({ "startup_command": "true", "env": { "PROJECT_FLAVOR": "mint" } }),
        "setting demo-api up",
    )
    .await;
    for (agent, body, what) in [
        (
            &ws.bravo,
            json!({ "title": "bravo-renamed" }),
            "renaming bravo",
        ),
        (
            &ws.notes,
            json!({ "auto_reopen": false }),
            "keeping notes from reopening",
        ),
    ] {
        send(
            client,
            Method::PATCH,
            &format!("/api/v1/sessions/{agent}"),
            &body,
            what,
        )
        .await;
    }
    for provider in ["fake", "quiet"] {
        let path = format!("/api/v1/sessions/{alpha}/tabs");
        let body = json!({ "provider": provider });
        let tab = post(client, &path, &body, "adding a tab to alpha").await;
        ws.alpha_tabs.push(text(&tab["tab_id"]).to_string());
    }
    let path = format!("/api/v1/sessions/{alpha}/tabs/reorder");
    let order = json!({ "tab_ids": ws.alpha_order() });
    post(client, &path, &order, "reordering alpha's tabs").await;
    send(
        client,
        Method::PUT,
        &format!("/api/v1/sessions/{alpha}/focused-tab"),
        &json!({ "tab_id": ws.alpha_tabs[1] }),
        "focusing alpha's second tab",
    )
    .await;
    let order = [&ws.charlie, &ws.scratch, &ws.alpha, &ws.notes, &ws.bravo];
    let order = json!({ "session_ids": order });
    post(
        client,
        "/api/v1/sessions/reorder-global",
        &order,
        "ordering the agents",
    )
    .await;
    let manual = json!({ "sort": "manual" });
    post(
        client,
        "/api/v1/ui/agent-sort",
        &manual,
        "sorting the agents by hand",
    )
    .await;
}

/// Uncommitted, staged and committed work in the two working copies.
async fn change_files(dux: &Dux) {
    dux.exec_ok(&format!(
        "set -e\n\
         cd {DEMO_API_WORKTREES}/alpha\n\
         printf 'more\\n' >> README.md\n\
         printf 'hi\\n' > notes.txt\n\
         mkdir -p docs && printf 'plan\\n' > docs/plan.md && git add docs/plan.md\n\
         cd {DEMO_API_WORKTREES}/bravo\n\
         printf 'ship it\\n' > PLAN.md && git add PLAN.md && git commit -qm 'Add the plan'\n"
    ))
    .await;
}

/// Settings, each moved off its default, a macro, a global variable, this dux's
/// name and favicon, and the link hint's one showing spent.
async fn change_settings(client: &Client) {
    let settings = json!({
        "ui": {
            "auto_reopen_agents": true,
            "copy_on_select": false,
            "terminal_font_size": 17,
            "always_show_tab_strip": true,
            "hint_toast_limit": 1
        },
        "defaults": { "enable_randomized_pet_name_by_default": true }
    });
    let path = "/api/v1/config/settings";
    send(client, Method::PATCH, path, &settings, "changing settings").await;
    let macros = json!({ "entries": [{ "name": "Review", "text": "Review the diff.", "surface": "agent" }] });
    send(
        client,
        Method::PUT,
        "/api/v1/macros",
        &macros,
        "saving a macro",
    )
    .await;
    let env = json!({ "env": { "TEAM_NAME": "otters" } });
    send(
        client,
        Method::PUT,
        "/api/v1/global-env",
        &env,
        "saving a variable",
    )
    .await;
    let identity = json!({ "title": "Continuation box", "favicon": "green" });
    let path = "/api/v1/config/instance-identity";
    post(client, path, &identity, "naming this dux").await;
    assert_eq!(
        claim_hint(client, "showing a hint").await,
        json!(true),
        "a hint shows once"
    );
    assert_eq!(
        claim_hint(client, "showing a hint again").await,
        json!(false),
        "a hint limited to one showing shows only once"
    );
}

/// alpha's terminal, a demo-api terminal with two tabs and a standalone one.
async fn open_terminals(client: &Client, ws: &Workspace) {
    let path = format!("/api/v1/projects/{}/terminals", ws.demo_api);
    let row = post(client, &path, &json!({}), "opening a project terminal").await;
    let path = format!("/api/v1/terminal-rows/{}/terminals", text(&row["row_id"]));
    post(
        client,
        &path,
        &json!({}),
        "adding a tab to the project terminal",
    )
    .await;
    let path = format!("/api/v1/sessions/{}/terminals", ws.alpha);
    ok(&client.post_empty(&path).await, "opening alpha's terminal");
    ok(
        &client.post_empty("/api/v1/terminals").await,
        "opening a standalone terminal",
    );
}

/// What the setup steps after the agents exist must have changed, by name: each
/// is read back before the restart and must differ from what it read as before
/// its step, so a step that did nothing cannot pass.
fn expected_from_steps(ws: &Workspace) -> Vec<(&'static str, String)> {
    let [third, first, second] = ws.alpha_order();
    let alpha_order = format!("{third} on quiet, {first} on fake, {second} on fake");
    [
        ("projects, in order", "demo-web, demo-api"),
        ("project demo-api: default provider", "fake"),
        ("project demo-api: startup command", "true"),
        ("project demo-api: environment", "PROJECT_FLAVOR=mint"),
        ("project demo-web: default provider", "fake"),
        ("project demo-web: auto-reopen", "false"),
        (
            "agents, in order",
            "charlie, scratch, alpha, notes, bravo-renamed",
        ),
        ("agent alpha: tabs, in order", &alpha_order),
        ("agent alpha: focused tab", &ws.alpha_tabs[1]),
        (
            "agent alpha: changes",
            "staged: A docs; unstaged: M README.md, ? notes.txt",
        ),
        ("agent bravo-renamed: commits of its own", "Add the plan"),
        ("agent notes: auto-reopen", "false"),
        ("setting agent_sort", "manual"),
        ("setting auto_reopen_agents", "true"),
        ("setting copy_on_select", "false"),
        ("setting terminal_font_size", "17"),
        ("setting always_show_tab_strip", "true"),
        ("setting hint_toast_limit", "1"),
        ("setting randomize_agent_names_by_default", "true"),
        ("setting title", "Continuation box"),
        ("setting favicon", "green"),
        (
            "setting macros",
            "name=Review, surface=agent, text=Review the diff.",
        ),
        ("setting global_env", "TEAM_NAME=otters"),
        ("setting pending_first_load", "unset"),
    ]
    .into_iter()
    .map(|(what, value)| (what, value.to_string()))
    .collect()
}

/// What creating the agents and the hook's provider changes must have made, by
/// name: read back before the restart like the rest, but not compared with a
/// state before, since creating them is the step (or, for the first tab, a later
/// step must leave it where it was).
fn expected_from_creation(ws: &Workspace) -> Vec<(&'static str, String)> {
    let bravo_copy = format!("of demo-api, branch bravo, at {DEMO_API_WORKTREES}/bravo");
    [
        ("agent alpha: first tab", ws.alpha_tabs[0].as_str()),
        ("agent bravo-renamed: working copy", &bravo_copy),
        (
            "agent notes: folder",
            &format!("folder at {NOTES_FOLDER}, chosen by the person"),
        ),
        ("agent notes: files in its folder", "NOTES.md"),
        (
            "agent scratch: folder",
            &format!("folder at {}, made by dux", ws.scratch_folder),
        ),
        // dux's mark, which lets it remove the folder with the agent, and the person's file.
        (
            "agent scratch: files in its folder",
            ".dux-agent-folder, draft.txt",
        ),
        ("provider fake: command", FAKE_AGENT),
        (
            "provider fake: resume arguments",
            &format!("[\"{RESUME_ARG}\"]"),
        ),
        ("provider quiet: command", FAKE_AGENT),
        ("provider quiet: resume arguments", "none"),
    ]
    .into_iter()
    .map(|(what, value)| (what, value.to_string()))
    .collect()
}

/// Fail naming every entry of `expected` that `baseline` already held: a setup
/// step that changed nothing.
fn assert_moved(baseline: &Kept, expected: &[(&str, String)]) {
    let unmoved: Vec<String> = expected
        .iter()
        .filter(|(what, value)| baseline.get(*what) == Some(value))
        .map(|(what, value)| format!("{what} was already {value}"))
        .collect();
    assert!(
        unmoved.is_empty(),
        "setup steps that changed nothing, so they prove nothing:\n  {}",
        unmoved.join("\n  ")
    );
}

/// Whether dux reopens the tabs that were running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoReopen {
    On,
    Off,
}

/// Set auto-reopen to `mode`, and read it back.
async fn set_auto_reopen(client: &Client, mode: AutoReopen) {
    let on = mode == AutoReopen::On;
    let settings = json!({ "ui": { "auto_reopen_agents": on } });
    let path = "/api/v1/config/settings";
    send(
        client,
        Method::PATCH,
        path,
        &settings,
        "setting auto-reopen",
    )
    .await;
    assert_eq!(
        bootstrap(client).await["auto_reopen_agents"],
        json!(on),
        "auto-reopen did not take the setting {mode:?}"
    );
}

/// What a restart must leave as it was, however dux stopped: the workspace,
/// no terminal listed, no program of the old run left, the spent hint quiet,
/// and no tab marked as having failed.
async fn assert_nothing_lost(
    dux: &Dux,
    client: &Client,
    before: &Kept,
    old_programs: &[(String, String)],
    how: &str,
) {
    assert_kept(before, &observe(dux, client).await, how);
    let failed: Vec<_> = tab_states(client)
        .await
        .into_iter()
        .filter(|(_, _, _, last)| last != CLEAN_LAST_RUN)
        .collect();
    assert!(
        failed.is_empty(),
        "after {how} no tab should read as failed; these do: {failed:?}"
    );
    assert_no_terminals(client, how).await;
    assert_ended(dux, old_programs, how).await;
    assert_eq!(
        claim_hint(client, "showing the spent hint after the restart").await,
        json!(false),
        "a hint that used up its showings stays quiet after a restart"
    );
}

/// A person quits with Ctrl-C, with auto-reopen off, and starts dux again.
async fn quit_with_auto_reopen_off(dux: &Dux, client: &Client) {
    set_auto_reopen(client, AutoReopen::Off).await;
    let before = observe(dux, client).await;
    let old_programs = programs(dux).await;
    assert_eq!(
        old_programs.len(),
        11,
        "each of the seven tabs and four terminals runs a program of its own: {old_programs:?}"
    );
    stop_and_start_again(dux, client, Stop::Interrupt).await;
    let how = "a Ctrl-C with auto-reopen off";
    let running: Vec<_> = tab_states(client)
        .await
        .into_iter()
        .filter(|(_, _, running, _)| *running)
        .collect();
    assert!(
        running.is_empty(),
        "with auto-reopen off every tab comes back dormant; these are running: {running:?}"
    );
    assert_nothing_lost(dux, client, &before, &old_programs, how).await;
}

/// Auto-reopen on, a tab of every agent started and bravo's stopped again, and
/// a terminal open; then dux is stopped with `stop` and started again.
async fn stop_with_auto_reopen_on(dux: &Dux, client: &Client, ws: &Workspace, stop: Stop) {
    set_auto_reopen(client, AutoReopen::On).await;
    let mut wanted = vec![
        ("alpha", &ws.alpha, ws.alpha_tabs[0].clone()),
        ("alpha", &ws.alpha, ws.alpha_tabs[2].clone()),
    ];
    for (title, agent) in [
        ("bravo-renamed", &ws.bravo),
        ("charlie", &ws.charlie),
        ("notes", &ws.notes),
        ("scratch", &ws.scratch),
    ] {
        wanted.push((title, agent, first_tab(client, title).await));
    }
    let already: Vec<String> = tab_states(client)
        .await
        .into_iter()
        .filter(|(_, _, running, _)| *running)
        .map(|(_, tab, _, _)| tab)
        .collect();
    for (title, agent, tab) in wanted.iter().filter(|(_, _, tab)| !already.contains(tab)) {
        let path = format!("/api/v1/sessions/{agent}/tabs/{tab}/start");
        ok(
            &client.post_empty(&path).await,
            &format!("starting {title}'s tab"),
        );
        wait_for_tab(client, title, tab, Process::Running).await;
    }
    let bravo_first = first_tab(client, "bravo-renamed").await;
    let path = format!("/api/v1/sessions/{}/tabs/{bravo_first}/stop", ws.bravo);
    ok(
        &client.post_empty(&path).await,
        "stopping bravo-renamed's tab",
    );
    wait_for_tab(client, "bravo-renamed", &bravo_first, Process::Dormant).await;
    ok(
        &client.post_empty("/api/v1/terminals").await,
        "opening a standalone terminal",
    );
    let before = observe(dux, client).await;
    let old_programs = programs(dux).await;

    stop_and_start_again(dux, client, stop).await;
    let how = match stop {
        Stop::Interrupt => "a Ctrl-C with auto-reopen on",
        Stop::Terminate => "a SIGTERM with auto-reopen on",
        Stop::Kill => "dux was killed with auto-reopen on",
    };
    let (alpha_first, scratch_first) = (&ws.alpha_tabs[0], first_tab(client, "scratch").await);
    wait_for_tab(client, "alpha", alpha_first, Process::Running).await;
    wait_for_tab(client, "scratch", &scratch_first, Process::Running).await;
    let back: Vec<_> = tab_states(client)
        .await
        .into_iter()
        .filter(|(_, _, running, _)| *running)
        .map(|(agent, tab, _, _)| format!("{agent} {tab}"))
        .collect();
    assert_eq!(
        back,
        vec![
            format!("scratch {scratch_first}"),
            format!("alpha {alpha_first}")
        ],
        "after {how}, only the first tabs that were running and may reopen come back: not \
         bravo-renamed's, which was stopped, nor alpha's extra tab, nor those of notes and \
         charlie, which may not reopen"
    );
    assert_nothing_lost(dux, client, &before, &old_programs, how).await;
    assert_resumed(dux, how).await;
}

/// Fail unless the running dux itself started two programs with the resume
/// argument, and no other program with that command line runs but those two and
/// what they start.
async fn assert_resumed(dux: &Dux, how: &str) {
    let pid = dux.dux_pid().await.expect("dux is running");
    let listing = dux.exec_ok("ps -eo pid=,ppid=,args=").await;
    if let Some(problem) = resume_problem(&listing, &pid.to_string()) {
        panic!(
            "after {how}, both reopened tabs should be given the provider's resume argument: {problem}"
        );
    }
}

/// What is wrong with the programs carrying the resume argument in a
/// `ps -eo pid=,ppid=,args=` listing, if anything: the programs the dux with
/// `dux_pid` started are the two reopened tabs, and every other one is either
/// started by one of those two (the fake agent's shell forks for `date`, and
/// the fork carries its parent's command line until it runs the program) or
/// left behind by something else. The listing is part of the answer.
fn resume_problem(listing: &str, dux_pid: &str) -> Option<String> {
    let resumed = format!("fake-agent {RESUME_ARG}");
    let matching: Vec<(&str, &str)> = listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (child, parent) = (parts.next()?, parts.next()?);
            line.contains(&resumed).then_some((child, parent))
        })
        .collect();
    let started: Vec<&str> = matching
        .iter()
        .filter(|(_, parent)| *parent == dux_pid)
        .map(|(child, _)| *child)
        .collect();
    let strays: Vec<&str> = matching
        .iter()
        .filter(|(child, parent)| !started.contains(child) && !started.contains(parent))
        .map(|(child, _)| *child)
        .collect();
    if started.len() == 2 && strays.is_empty() {
        return None;
    }
    Some(format!(
        "dux {dux_pid} started {} of them ({}), unexplained: {}; every process (pid, parent, \
         arguments):\n{listing}",
        started.len(),
        started.join(", "),
        strays.join(", ")
    ))
}

/// Situation: a brand-new `dux server`, its config made on first start, with
/// the fake provider given a resume argument and a second provider of the
/// person's own, `quiet`, added the way a person does it while dux is stopped
/// (`dux providers edit` and `add`), and two demo repositories on disk.
///
/// Task: a person sets dux up and uses it for a while, then quits it with
/// Ctrl-C, with auto-reopen off and again with it on, and starts it again each
/// time; later dux is killed outright (a crash, the machine's out-of-memory
/// killer) and started again. Nothing they set up may be lost any time, and what
/// dux promises to bring back must come back.
///
/// Action: dismiss the welcome; add both repositories as projects, point both at
/// the fake provider, put the second one first, give the first a startup command
/// and an environment variable and keep the second from reopening its agents;
/// make three agents in worktrees, one renamed, one with three tabs (one on
/// `quiet`) reordered and a focused tab, one with a commit of its own, a
/// standalone agent in a folder the person made, kept from reopening, and one in
/// a folder dux makes; put the agents in an order of the person's own; change
/// uncommitted files; move settings off their defaults, add a macro, the global
/// environment, the tab title and favicon, and spend a hint's one showing; open
/// an agent's terminal, a project terminal with two tabs and a standalone
/// terminal. Turn auto-reopen off, quit with Ctrl-C and start again. Then turn
/// auto-reopen on, start a tab of every agent, stop one, quit with Ctrl-C and
/// start again; start the tabs that did not come back, and kill dux; start
/// again.
///
/// Result: every setting, project value and provider the journey sets reads back
/// as set, and differently from before, ahead of the first restart. After each
/// start, every project, agent, tab (its id, provider, place and whether it is
/// the first), focused tab, branch, commit, changed file, folder and file,
/// setting, macro, variable, provider, title, favicon and the spent hint is as it
/// was, nothing new appears and no tab reads as failed. After the Ctrl-C with
/// auto-reopen off, every tab is back dormant. After the Ctrl-C and the kill with
/// auto-reopen on, exactly the first tabs that were running and may reopen are
/// running again, with the resume argument; a stopped tab, an extra tab of a
/// provider whose conversations dux does not track, an agent kept from reopening
/// and an agent of a project kept from reopening stay dormant. Every time no
/// terminal comes back or is listed anywhere, and no program or shell the old dux
/// started is left running.
#[tokio::test(flavor = "multi_thread")]
async fn continuation_dux_keeps_the_workspace_across_a_quit_and_a_crash() {
    journey("continuation", Duration::from_secs(420), async {
        let dux = Dux::start(
            DuxOptions::exposed()
                .with_restart_loop()
                .with_hook(&format!(
                    "set -e\ndux providers edit fake --resume-arg {RESUME_ARG} --yes\n\
             dux providers add quiet --command {FAKE_AGENT} --yes\n"
                )),
        )
        .await;
        let client = dux.client().await;

        let fresh = bootstrap(&client).await;
        assert!(
            !fresh["pending_first_load"].is_null(),
            "a brand-new dux greets with its welcome, so dismissing it is a choice to keep: {}",
            fresh["pending_first_load"]
        );
        let mut baseline = Kept::new();
        observe_settings(&client, &mut baseline).await;
        let dismissed = client.post_empty("/api/v1/first-load/dismiss").await;
        ok(&dismissed, "dismissing the welcome");
        let mut ws = add_agents(&dux, &client, &mut baseline).await;
        for (what, value) in observe(&dux, &client).await {
            baseline.entry(what).or_insert(value);
        }
        arrange(&client, &mut ws).await;
        change_files(&dux).await;
        change_settings(&client).await;
        open_terminals(&client, &ws).await;
        let set_up = observe(&dux, &client).await;
        let by_steps = expected_from_steps(&ws);
        assert_moved(&baseline, &by_steps);
        assert_holds(&set_up, &by_steps);
        assert_holds(&set_up, &expected_from_creation(&ws));
        let terminals = client.get("/api/v1/workspace").await.json()["terminals"].clone();
        assert_eq!(
            list(&terminals).len(),
            4,
            "four terminals are open: {terminals}"
        );

        quit_with_auto_reopen_off(&dux, &client).await;
        stop_with_auto_reopen_on(&dux, &client, &ws, Stop::Interrupt).await;
        stop_with_auto_reopen_on(&dux, &client, &ws, Stop::Kill).await;
    })
    .await;
}

#[test]
fn the_resume_check_counts_what_dux_started_and_names_the_rest() {
    let two = "  10     1 dux server\n  20    10 /bin/sh /usr/local/bin/fake-agent continue-here\n  21    10 /bin/sh /usr/local/bin/fake-agent continue-here\n  22    10 bash\n";
    assert_eq!(resume_problem(two, "10"), None);

    // A fork of one of the two, before it runs `date`, is not a third program.
    let forked = format!("{two}  30    20 /bin/sh /usr/local/bin/fake-agent continue-here\n");
    assert_eq!(resume_problem(&forked, "10"), None);

    // A program a stopped dux left behind, or a third one a start made, is.
    let left = format!("{two}  40     1 /bin/sh /usr/local/bin/fake-agent continue-here\n");
    let problem = resume_problem(&left, "10").expect("a leftover is a problem");
    assert!(problem.contains("unexplained: 40"), "{problem}");
    assert!(problem.contains("  22    10 bash"), "{problem}");
    let third = format!("{two}  41    10 /bin/sh /usr/local/bin/fake-agent continue-here\n");
    assert!(resume_problem(&third, "10").is_some());

    // Two such programs that another dux started do not count for this one.
    let other = two.replace("    10 ", "    99 ");
    assert!(resume_problem(&other, "10").is_some());
}
