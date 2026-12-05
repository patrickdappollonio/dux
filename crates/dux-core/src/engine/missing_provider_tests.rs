use std::sync::mpsc;

use crate::config::{
    Config, ProviderCommandConfig, load_config, load_config_for_reload, provider_config,
};
use crate::engine::test_support::{sample_project, sample_session, test_engine};
use crate::engine::{Command, EventReaction, ReconnectMode, ReconnectPlan};
use crate::ids::{TabId, TabIdRef};
use crate::model::{AgentTab, ProviderKind};
use crate::statusline::StatusTone;
use crate::worker::{AgentLaunchKind, CreateAgentRequest, WorkerEvent};

fn drain_poller_warnings(engine: &mut crate::engine::Engine) -> Vec<String> {
    let mut warnings = Vec::new();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let WorkerEvent::PollerStatus(status) = event
            && status.tone == StatusTone::Warning
        {
            warnings.push(status.message.clone());
        }
    }
    warnings
}

fn collect_warning_statuses(reaction: &EventReaction, out: &mut Vec<String>) {
    match reaction {
        EventReaction::Status(status) if status.tone == StatusTone::Warning => {
            out.push(status.message.clone());
        }
        EventReaction::Multi(items) => {
            for item in items {
                collect_warning_statuses(item, out);
            }
        }
        _ => {}
    }
}

#[test]
fn missing_provider_resolves_to_default_never_bare_command() {
    let mut config = crate::test_provider::harmless_config();
    config.defaults.provider = "codex".to_string();
    config
        .providers
        .commands
        .get_mut("codex")
        .expect("codex configured")
        .command = "sh".to_string();

    // `echo` is a real binary on PATH but not a configured provider: a lookup
    // by that name resolves to the default provider, never to `echo` itself.
    let resolved = provider_config(&config, &ProviderKind::new("echo"));
    assert_eq!(resolved.command, "sh");
}

#[test]
fn missing_default_provider_falls_back_to_claude_on_load_and_reload() {
    let (mut engine, _tmp) = test_engine();
    let body = "[defaults]\nprovider = \"echo\"\n";
    std::fs::write(&engine.paths.config_path, body).unwrap();

    let loaded = load_config(&engine.paths).expect("load config");
    assert_eq!(loaded.default_provider().as_str(), "claude");
    assert_eq!(loaded.defaults.provider, "claude");

    let corrections = crate::config::load_corrections_of(body);
    assert!(
        corrections
            .iter()
            .any(|(path, msg)| path == &["defaults", "provider"]
                && msg.contains("echo")
                && msg.contains("claude")),
        "load corrections should name both missing default and claude: {corrections:?}"
    );

    engine.config = loaded;
    engine.normalize_restored_sessions();
    let boot_warnings = drain_poller_warnings(&mut engine);
    assert!(
        boot_warnings
            .iter()
            .any(|msg| msg.contains("echo") && msg.contains("claude")),
        "boot should surface a warning naming both missing default and claude: {boot_warnings:?}"
    );

    // Reloading the same unchanged broken default must NOT repeat the warning.
    let reloaded = load_config_for_reload(&engine.paths).expect("reload config");
    assert_eq!(reloaded.default_provider().as_str(), "claude");
    engine.config = reloaded;
    engine.retune_after_config_swap();
    let unchanged_warnings = drain_poller_warnings(&mut engine);
    assert!(
        unchanged_warnings.is_empty(),
        "unchanged reload should not repeat the missing-default warning: {unchanged_warnings:?}"
    );

    // Changing `[defaults] provider` to a different missing provider warns again.
    std::fs::write(
        &engine.paths.config_path,
        "[defaults]\nprovider = \"other-missing\"\n",
    )
    .unwrap();
    let changed = load_config_for_reload(&engine.paths).expect("reload changed default");
    assert_eq!(changed.default_provider().as_str(), "claude");
    engine.config = changed;
    engine.retune_after_config_swap();
    let reload_warnings = drain_poller_warnings(&mut engine);
    assert!(
        reload_warnings
            .iter()
            .any(|msg| msg.contains("other-missing") && msg.contains("claude")),
        "reload with a newly missing default should warn naming it and claude: {reload_warnings:?}"
    );
}

#[test]
fn load_reconciles_missing_provider_on_project_agent_and_tab() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.name = "api".to_string();
    project.explicit_default_provider = Some(ProviderKind::new("gone-proj"));
    project.default_provider = ProviderKind::new("gone-proj");
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/a");
    session.provider = ProviderKind::new("gone-agent");
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("gone-tab"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

    engine.normalize_restored_sessions();

    assert_eq!(engine.projects[0].default_provider.as_str(), "codex");
    let warnings = drain_poller_warnings(&mut engine);
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("api") && m.contains("gone-proj") && m.contains("codex")),
        "missing project warning: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("s1-title") && m.contains("gone-agent") && m.contains("codex")),
        "missing agent warning: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("s1-title") && m.contains("gone-tab") && m.contains("codex")),
        "missing tab warning: {warnings:?}"
    );
}

#[test]
fn load_falls_back_to_claude_when_default_and_entity_providers_are_both_missing() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "gone-default".to_string();

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.name = "web".to_string();
    project.explicit_default_provider = Some(ProviderKind::new("gone-proj"));
    project.default_provider = ProviderKind::new("gone-proj");
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/b");
    session.provider = ProviderKind::new("gone-agent");
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("gone-tab"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

    engine.normalize_restored_sessions();

    assert_eq!(engine.config.default_provider().as_str(), "claude");
    assert_eq!(engine.projects[0].default_provider.as_str(), "claude");
    let warnings = drain_poller_warnings(&mut engine);
    for missing in ["gone-default", "gone-proj", "gone-agent", "gone-tab"] {
        assert!(
            warnings
                .iter()
                .any(|m| m.contains(missing) && m.contains("claude")),
            "expected warning for {missing} falling back to claude: {warnings:?}"
        );
    }
}

#[test]
fn reload_removing_custom_provider_warns_and_falls_back_for_project_agent_and_tab() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();
    engine.config.providers.commands.insert(
        "mytool".to_string(),
        ProviderCommandConfig {
            command: "sh".to_string(),
            ..Default::default()
        },
    );

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.name = "core".to_string();
    project.explicit_default_provider = Some(ProviderKind::new("mytool"));
    project.default_provider = ProviderKind::new("mytool");
    engine
        .session_store
        .upsert_project(&crate::config::ProjectConfig {
            id: project.id.clone(),
            path: project.path.clone(),
            name: Some(project.name.clone()),
            default_provider: Some("mytool".to_string()),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .unwrap();
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/c");
    session.provider = ProviderKind::new("mytool");
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("mytool"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

    // Reload a config where `mytool` was removed by hand.
    std::fs::write(
        &engine.paths.config_path,
        "[defaults]\nprovider = \"codex\"\n",
    )
    .unwrap();
    let reloaded = load_config_for_reload(&engine.paths).expect("reload config");
    engine.config = reloaded;
    engine.retune_after_config_swap();

    assert_eq!(engine.projects[0].default_provider.as_str(), "codex");
    let warnings = drain_poller_warnings(&mut engine);
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("core") && m.contains("mytool") && m.contains("codex")),
        "reload project warning: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("Agent") && m.contains("mytool") && m.contains("codex")),
        "reload agent warning: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("tab") && m.contains("mytool") && m.contains("codex")),
        "reload tab warning: {warnings:?}"
    );
}

#[test]
fn starting_an_agent_with_a_missing_provider_launches_fallback_and_warns() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();

    let mut session = sample_session("s1", "p1", "feat/missing");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    engine.sessions.push(session);

    let plan = engine
        .reconnect_plan("s1", ReconnectMode::Normal, (24, 80))
        .expect("reconnect plan");
    let ReconnectPlan::Launch { request, .. } = plan else {
        panic!("expected Launch plan");
    };
    assert_eq!(request.provider.as_str(), "codex");
    assert_eq!(request.provider_config.command, "sh");

    engine
        .apply(Command::DispatchAgentLaunch { request })
        .expect("dispatch launch");

    let mut warnings = Vec::new();
    let mut ready = false;
    for _ in 0..200 {
        if let Ok(event) = engine.worker_rx.try_recv() {
            if matches!(event, WorkerEvent::AgentLaunchReady(_)) {
                ready = true;
            }
            let reaction = engine.process_worker_event(event);
            collect_warning_statuses(&reaction, &mut warnings);
            if ready {
                break;
            }
            continue;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ready, "launch did not become ready");
    assert_eq!(
        engine.running_provider_for(&engine.sessions[0]).as_str(),
        "codex"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("echo") && m.contains("codex")),
        "expected missing-provider start warning naming echo and codex: {warnings:?}"
    );
}

#[test]
fn starting_a_dormant_tab_with_a_missing_provider_launches_fallback_and_warns() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "gone-default".to_string();

    let mut session = sample_session("s1", "p1", "feat/tab-missing");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-missing".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("echo"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

    let request = engine
        .dormant_tab_launch_request("tab-missing", (24, 80))
        .expect("dormant tab request");
    assert_eq!(request.provider.as_str(), "claude");
    assert_eq!(request.provider_config.command, "sh");

    engine
        .apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatch tab launch");

    let mut warnings = Vec::new();
    let mut ready = false;
    for _ in 0..200 {
        if let Ok(event) = engine.worker_rx.try_recv() {
            if matches!(event, WorkerEvent::AgentLaunchReady(_)) {
                ready = true;
            }
            let reaction = engine.process_worker_event(event);
            collect_warning_statuses(&reaction, &mut warnings);
            if ready {
                break;
            }
            continue;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ready, "tab launch did not become ready");
    assert_eq!(
        engine
            .tab_running_provider(&engine.sessions[0], TabIdRef::new("tab-missing"))
            .as_str(),
        "claude"
    );
    assert!(
        warnings
            .iter()
            .any(|m| m.contains("echo") && m.contains("claude")),
        "expected missing-provider tab start warning naming echo and claude: {warnings:?}"
    );
}

#[test]
fn creating_a_standalone_agent_with_a_missing_provider_launches_fallback_and_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("notes");
    std::fs::create_dir_all(&folder).unwrap();
    let paths = crate::config::DuxPaths {
        root: tmp.path().to_path_buf(),
        config_path: tmp.path().join("config.toml"),
        sessions_db_path: tmp.path().join("sessions.sqlite3"),
        worktrees_root: tmp.path().join("worktrees"),
        lock_path: tmp.path().join("dux.lock"),
        socket_path: tmp.path().join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();

    let mut config: Config = crate::test_provider::harmless_config();
    config.defaults.provider = "codex".to_string();

    let (tx, rx) = mpsc::channel();
    crate::agent_job::run_create_agent_job(
        CreateAgentRequest::Standalone {
            folder,
            title: "notes".to_string(),
            provider: ProviderKind::new("echo"),
        },
        paths,
        &config,
        &tx,
        (80, 24),
        "op-standalone".to_string(),
        crate::term_identity::TerminalIdentity::default(),
        crate::agent_job::CreateJobRegistries::default(),
    );

    let mut ready_data = None;
    while let Ok(event) = rx.try_recv() {
        if let WorkerEvent::AgentLaunchReady(data) = event {
            ready_data = Some(data);
        }
    }
    let ready = ready_data.expect("standalone create should launch fallback provider");
    assert_eq!(ready.request.provider.as_str(), "codex");
    assert_eq!(ready.request.session.provider.as_str(), "codex");
    assert_eq!(ready.request.provider_config.command, "sh");
    let AgentLaunchKind::Create {
        status_message,
        status_warns,
        ..
    } = ready.request.kind
    else {
        panic!("expected Create launch kind");
    };
    assert!(status_warns, "fallback create should warn");
    let text = status_message.to_string();
    assert!(
        text.contains("echo") && text.contains("codex"),
        "create warning should name missing provider and fallback: {text}"
    );
}

#[test]
fn creating_a_managed_agent_with_a_missing_provider_launches_fallback_and_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "test"]);
    run_git(&["config", "user.email", "t@t"]);
    run_git(&["commit", "--allow-empty", "-m", "init"]);

    let paths = crate::config::DuxPaths {
        root: tmp.path().to_path_buf(),
        config_path: tmp.path().join("config.toml"),
        sessions_db_path: tmp.path().join("sessions.sqlite3"),
        worktrees_root: tmp.path().join("worktrees"),
        lock_path: tmp.path().join("dux.lock"),
        socket_path: tmp.path().join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();

    let mut config = crate::test_provider::harmless_config();
    config.defaults.provider = "codex".to_string();

    let mut project = sample_project("p1", repo.to_str().unwrap());
    project.default_provider = ProviderKind::new("echo");

    let (tx, rx) = mpsc::channel();
    crate::agent_job::run_create_agent_job(
        CreateAgentRequest::NewProject {
            project,
            custom_name: Some("fallback-branch".to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        },
        paths,
        &config,
        &tx,
        (80, 24),
        "op-managed".to_string(),
        crate::term_identity::TerminalIdentity::default(),
        crate::agent_job::CreateJobRegistries::default(),
    );

    let mut ready_data = None;
    while let Ok(event) = rx.try_recv() {
        if let WorkerEvent::AgentLaunchReady(data) = event {
            ready_data = Some(data);
        }
    }
    let ready = ready_data.expect("managed create should launch fallback provider");
    assert_eq!(ready.request.provider.as_str(), "codex");
    assert_eq!(ready.request.session.provider.as_str(), "codex");
    assert_eq!(ready.request.provider_config.command, "sh");
    let AgentLaunchKind::Create {
        status_message,
        status_warns,
        ..
    } = ready.request.kind
    else {
        panic!("expected Create launch kind");
    };
    assert!(status_warns, "managed fallback create should warn");
    let text = status_message.to_string();
    assert!(
        text.contains("echo") && text.contains("codex"),
        "managed create warning should name missing provider and fallback: {text}"
    );
    assert!(
        text.contains("Created codex agent") && !text.contains("Created echo agent"),
        "managed create completion status must name fallback provider codex, not missing echo: {text}"
    );
}

fn setup_managed_create_fixture() -> (
    tempfile::TempDir,
    crate::config::DuxPaths,
    crate::config::Config,
    crate::model::Project,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let run_git = |args: &[&str]| {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "test"]);
    run_git(&["config", "user.email", "t@t"]);
    run_git(&["commit", "--allow-empty", "-m", "init"]);

    let existing_wt = tmp.path().join("existing-wt");
    run_git(&[
        "worktree",
        "add",
        "-b",
        "existing-branch",
        existing_wt.to_str().unwrap(),
    ]);
    let external_wt = tmp.path().join("external-wt");
    run_git(&[
        "worktree",
        "add",
        "-b",
        "external-branch",
        external_wt.to_str().unwrap(),
    ]);

    let paths = crate::config::DuxPaths {
        root: tmp.path().to_path_buf(),
        config_path: tmp.path().join("config.toml"),
        sessions_db_path: tmp.path().join("sessions.sqlite3"),
        worktrees_root: tmp.path().join("worktrees"),
        lock_path: tmp.path().join("dux.lock"),
        socket_path: tmp.path().join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();

    let mut config = crate::test_provider::harmless_config();
    config.defaults.provider = "codex".to_string();

    let mut project = sample_project("p1", repo.to_str().unwrap());
    project.default_provider = ProviderKind::new("echo");
    (tmp, paths, config, project, existing_wt, external_wt)
}

#[test]
fn managed_create_variants_with_missing_provider_name_fallback_in_progress_and_status() {
    let (_tmp, paths, config, project, existing_wt, external_wt) = setup_managed_create_fixture();

    let run_case = |req: CreateAgentRequest, op_id: &str| {
        let (tx, rx) = mpsc::channel();
        crate::agent_job::run_create_agent_job(
            req,
            paths.clone(),
            &config,
            &tx,
            (80, 24),
            op_id.to_string(),
            crate::term_identity::TerminalIdentity::default(),
            crate::agent_job::CreateJobRegistries::default(),
        );
        let mut progress = Vec::new();
        let mut ready = None;
        while let Ok(event) = rx.try_recv() {
            match event {
                WorkerEvent::CreateAgentProgress { message, .. } => {
                    progress.push(message.to_string());
                }
                WorkerEvent::AgentLaunchReady(data) => ready = Some(data),
                _ => {}
            }
        }
        let data = ready.expect("expected AgentLaunchReady");
        let AgentLaunchKind::Create { status_message, .. } = data.request.kind else {
            panic!("expected Create launch kind");
        };
        (progress, status_message.to_string())
    };

    // 1. ForkSession with missing source.provider
    let mut source_session = sample_session("src-1", "p1", "existing-branch");
    source_session
        .workspace
        .as_managed_mut()
        .unwrap()
        .worktree_path = existing_wt.to_string_lossy().into_owned();
    source_session.provider = ProviderKind::new("echo");
    let (_, fork_text) = run_case(
        CreateAgentRequest::ForkSession {
            project: project.clone(),
            source_session: Box::new(source_session),
            source_label: "src-1".to_string(),
            custom_name: Some("forked-branch".to_string()),
        },
        "op-fork",
    );
    assert!(
        fork_text.contains("Forked codex agent") && !fork_text.contains("Forked echo agent"),
        "fork status must name codex, not echo: {fork_text}"
    );

    // 2. ExistingManagedWorktree with missing project.default_provider
    let (existing_progress, existing_text) = run_case(
        CreateAgentRequest::ExistingManagedWorktree {
            project: project.clone(),
            worktree_path: existing_wt.clone(),
            branch_name: "existing-branch".to_string(),
            custom_name: None,
        },
        "op-existing",
    );
    assert!(
        existing_progress
            .iter()
            .any(|p| p.contains("Launching codex in existing worktree"))
            && !existing_progress
                .iter()
                .any(|p| p.contains("Launching echo in existing worktree")),
        "existing-worktree progress must name codex, not echo: {existing_progress:?}"
    );
    assert!(
        existing_text.contains("Imported codex agent")
            && !existing_text.contains("Imported echo agent"),
        "existing-worktree status must name codex, not echo: {existing_text}"
    );

    // 3. ForkExternalWorktree with missing project.default_provider
    let (_, external_text) = run_case(
        CreateAgentRequest::ForkExternalWorktree {
            project: project.clone(),
            source_worktree_path: external_wt,
            source_label: "external-branch".to_string(),
            source_branch: "external-branch".to_string(),
            custom_name: Some("from-external".to_string()),
        },
        "op-external",
    );
    assert!(
        external_text.contains("Created codex agent")
            && !external_text.contains("Created echo agent"),
        "external-worktree status must name codex, not echo: {external_text}"
    );
}

#[test]
fn startup_auto_reopen_failure_with_missing_provider_emits_web_followup_warning() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();

    let mut session = sample_session("s1", "p1", "feat/reopen");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    engine.sessions.push(session.clone());

    let request = engine.build_agent_launch_request(
        session,
        crate::model::ConversationStart::Fresh,
        (24, 80),
        AgentLaunchKind::StartupAutoReopen,
    );
    assert_eq!(request.replaced_missing_provider.as_deref(), Some("echo"));

    let reaction = engine.process_worker_event(WorkerEvent::AgentLaunchFailed(Box::new(
        crate::worker::AgentLaunchFailedData {
            request,
            message: "spawn failed".to_string(),
        },
    )));
    let followup = engine.drive_web_launch_followup(&reaction);
    assert!(
        followup.statuses.iter().any(|s| {
            s.tone == "warning"
                && s.message.contains("Couldn't auto-reopen agent")
                && s.message.contains("spawn failed")
        }),
        "startup auto-reopen failure with missing provider must surface web followup warning: {:?}",
        followup.statuses
    );
}

#[test]
fn tab_resume_decision_detects_collision_against_resolved_fallback_provider() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();
    engine
        .config
        .providers
        .commands
        .get_mut("codex")
        .expect("codex")
        .resume_args = Some(vec!["--continue".to_string()]);

    let mut session = sample_session("s1", "p1", "feat/collide");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    session.started_providers = vec!["codex".to_string()];
    engine.sessions.push(session.clone());

    let extra_tab = AgentTab {
        id: "tab-codex".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("codex"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine
        .agent_tabs
        .insert(TabId::new(extra_tab.id.clone()), extra_tab);
    engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new(
        "tab-codex",
    )));

    let decision = engine.tab_resume_decision(
        &session,
        session.slot_tab_id(),
        &session.provider,
        crate::model::ConversationStart::Resume,
    );
    assert_eq!(
        decision,
        crate::model::ConversationStart::Fresh,
        "unresolved missing provider `echo` falling back to `codex` must detect live sibling `codex` collision"
    );
}

#[test]
fn reconnect_with_missing_provider_matching_default_omits_contradictory_divergence_note() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.default_provider = ProviderKind::new("codex");
    project.explicit_default_provider = None;
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/no-diverge");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    engine.sessions.push(session);

    let plan = engine
        .reconnect_plan("s1", ReconnectMode::Normal, (24, 80))
        .expect("reconnect plan");
    let ReconnectPlan::Launch { request, .. } = plan else {
        panic!("expected Launch plan");
    };
    let AgentLaunchKind::Reconnect { status_message } = request.kind else {
        panic!("expected Reconnect launch kind");
    };
    let text = status_message.to_string();
    assert!(
        text.contains("Started fresh codex session"),
        "expected fallback provider codex in status: {text}"
    );
    assert!(
        !text.contains("Note: this agent uses echo"),
        "reconnect status must not append contradictory divergence note naming missing echo: {text}"
    );
}

#[test]
fn unwatched_web_boot_preserves_all_missing_provider_warnings_after_replay_window() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "gone-default".to_string();

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.name = "web".to_string();
    project.explicit_default_provider = Some(ProviderKind::new("gone-proj"));
    project.default_provider = ProviderKind::new("gone-proj");
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/b");
    session.provider = ProviderKind::new("gone-agent");
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("gone-tab"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

    engine.normalize_restored_sessions();

    // Drive `KeyedStatusController` in `Emit` mode with nobody connected (`mark_unwatched`),
    // then advance past `FINAL_REPLAY_WINDOW` and verify every missing provider reaches the
    // first connecting browser via `take_late_finals()`.
    let t0 = std::time::Instant::now();
    let mut controller = crate::statusline::KeyedStatusController::emitting_finals();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let WorkerEvent::PollerStatus(status) = event {
            controller.set(t0, status.key.clone(), status.tone, status.message);
            controller.mark_unwatched(status.key.as_deref());
        }
    }
    let _ = controller.tick(
        t0 + crate::statusline::FINAL_REPLAY_WINDOW + std::time::Duration::from_secs(1),
        crate::statusline::BUSY_TIMEOUT,
    );
    let late = controller.take_late_finals();
    let combined: String = late
        .iter()
        .map(|s| s.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for missing in ["gone-default", "gone-proj", "gone-agent", "gone-tab"] {
        assert!(
            combined.contains(missing) && combined.contains("claude"),
            "late finals after unwatched boot must keep {missing} -> claude, got: {late:?}"
        );
    }
}

fn seed_missing_mytool_engine() -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();
    engine.config.providers.commands.insert(
        "mytool".to_string(),
        ProviderCommandConfig {
            command: "sh".to_string(),
            ..Default::default()
        },
    );

    let mut project = sample_project("p1", tmp.path().to_str().unwrap());
    project.name = "core".to_string();
    project.explicit_default_provider = Some(ProviderKind::new("mytool"));
    project.default_provider = ProviderKind::new("mytool");
    engine
        .session_store
        .upsert_project(&crate::config::ProjectConfig {
            id: project.id.clone(),
            path: project.path.clone(),
            name: Some(project.name.clone()),
            default_provider: Some("mytool".to_string()),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .unwrap();
    engine.projects.push(project);

    let mut session = sample_session("s1", "p1", "feat/c");
    session.provider = ProviderKind::new("mytool");
    engine.sessions.push(session);

    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("mytool"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
    (engine, tmp)
}

/// A reload surface that reads `config.toml` through the real loader, as the
/// web server's does.
#[derive(Debug)]
struct FileReloadSurface;

impl crate::engine::ConfigSurface for FileReloadSurface {
    fn start_surface(&self) -> crate::config::Surface {
        crate::config::Surface::DuxServer
    }

    fn reload(&self, paths: crate::config::DuxPaths, worker_tx: mpsc::Sender<WorkerEvent>) {
        let guard = crate::engine::ReloadCompletionGuard::new(worker_tx);
        guard.complete(load_config_for_reload(&paths).map_err(|error| error.to_string()));
    }

    fn recover_render(&self, config: &Config) -> String {
        crate::config_write::render_config_plain(config)
    }
}

#[test]
fn unrelated_and_deferred_reloads_do_not_repeat_or_double_emit_missing_provider_warnings() {
    let (mut engine, _tmp) = seed_missing_mytool_engine();
    engine.surface = Box::new(FileReloadSurface);

    // Reload removing `mytool` while a deferred command is queued (forces the pre-swap +
    // ApplyReloadedConfig two-step reload path through the real reload worker).
    std::fs::write(
        &engine.paths.config_path,
        "[defaults]\nprovider = \"codex\"\n",
    )
    .unwrap();
    engine.apply(Command::ReloadConfig).expect("start reload");
    let mut env = std::collections::BTreeMap::new();
    env.insert("DEFERRED_KEY".to_string(), "1".to_string());
    engine
        .apply(Command::PersistGlobalEnv { env })
        .expect("queue deferred config change");
    let reload_event = {
        let mut found = None;
        for _ in 0..300 {
            if let Ok(event) = engine.worker_rx.try_recv() {
                if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                    found = Some(event);
                    break;
                }
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        found.expect("ConfigReloadReady from worker")
    };
    let reaction = engine.process_worker_event(reload_event);
    // Surface applies the returned ApplyReloadedConfig and retunes again.
    let EventReaction::Multi(parts) = reaction else {
        panic!("expected Multi reaction for deferred reload");
    };
    let surfaced = parts
        .into_iter()
        .find_map(|r| match r {
            EventReaction::ApplyReloadedConfig(cfg) => Some(*cfg),
            _ => None,
        })
        .expect("deferred reload must surface ApplyReloadedConfig");
    engine.config = surfaced;
    engine.retune_after_config_swap();

    let warnings = drain_poller_warnings(&mut engine);
    assert_eq!(
        warnings.len(),
        1,
        "deferred reload must emit missing-provider warning once, not twice: {warnings:?}"
    );
    assert!(
        warnings[0].contains("core")
            && warnings[0].contains("mytool")
            && warnings[0].contains("codex"),
        "expected missing mytool warning falling back to the file's codex: {warnings:?}"
    );

    // Unrelated reload (only [ui] changed, same fallback `codex`): must emit ZERO repeat warnings.
    std::fs::write(
        &engine.paths.config_path,
        "[defaults]\nprovider = \"codex\"\n\n[ui]\ncopy_on_select = false\n",
    )
    .unwrap();
    let unrelated = load_config_for_reload(&engine.paths).expect("unrelated reload");
    engine.config = unrelated;
    engine.retune_after_config_swap();
    let repeat = drain_poller_warnings(&mut engine);
    assert!(
        repeat.is_empty(),
        "unrelated reload must not repeat already-warned missing providers: {repeat:?}"
    );

    // Changing the fallback (`defaults.provider` -> `opencode`) changes what each thing uses,
    // so it warns again with the new fallback.
    std::fs::write(
        &engine.paths.config_path,
        "[defaults]\nprovider = \"opencode\"\n",
    )
    .unwrap();
    let new_fallback = load_config_for_reload(&engine.paths).expect("new fallback reload");
    engine.config = new_fallback;
    engine.retune_after_config_swap();
    let changed = drain_poller_warnings(&mut engine);
    assert_eq!(
        changed.len(),
        1,
        "changing fallback provider should warn once with the new fallback: {changed:?}"
    );
    assert!(
        changed[0].contains("mytool") && changed[0].contains("opencode"),
        "expected updated fallback opencode: {changed:?}"
    );
}

#[test]
fn slot_tab_resume_fallback_with_missing_provider_does_not_emit_second_warning() {
    let (mut engine, tmp) = test_engine();
    engine.config.defaults.provider = "codex".to_string();

    let mut session = sample_session("s1", "p1", "feat/fallback");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    session.started_providers = vec!["codex".to_string()];
    let slot_id = session.slot_tab_id().to_owned();
    engine.sessions.push(session);
    // Simulate a live slot tab that launched with fallback `codex` (already pinned)
    // and is in the resume-fallback window.
    engine
        .running_provider_pins
        .insert(slot_id.clone(), ProviderKind::new("codex"));
    engine
        .resume_fallback_candidates
        .insert(slot_id.clone(), std::time::Instant::now());

    let outcome = engine.retry_resume_fallback(
        slot_id.as_str(),
        (24, 80),
        "Started a fresh codex session.".into(),
    );
    assert!(
        matches!(
            outcome,
            crate::engine::ResumeFallbackOutcome::Retried { .. }
        ),
        "expected Retried outcome"
    );

    let mut warnings = Vec::new();
    let mut ready = false;
    for _ in 0..200 {
        if let Ok(event) = engine.worker_rx.try_recv() {
            if matches!(event, WorkerEvent::AgentLaunchReady(_)) {
                ready = true;
            }
            let reaction = engine.process_worker_event(event);
            collect_warning_statuses(&reaction, &mut warnings);
            if ready {
                break;
            }
            continue;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ready, "resume fallback launch did not become ready");
    assert!(
        warnings.is_empty(),
        "resume fallback retry on the same start must not emit a second missing-provider warning: {warnings:?}"
    );
}

fn drain_withdrawals(engine: &mut crate::engine::Engine) -> Vec<String> {
    let mut keys = Vec::new();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let WorkerEvent::PollerStatusWithdrawn(key) = event {
            keys.push(key);
        }
    }
    keys
}

#[test]
fn removing_the_last_tab_or_agent_naming_a_missing_provider_withdraws_the_warning() {
    let (mut engine, _tmp) = test_engine();
    let session = sample_session("s1", "p1", "feat/x");
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);
    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("ghost"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
    engine.reconcile_missing_providers();
    assert_eq!(drain_poller_warnings(&mut engine).len(), 1);

    engine.close_tab("s1", "tab-1").expect("close the tab");
    assert_eq!(
        drain_withdrawals(&mut engine),
        vec![crate::engine::MISSING_PROVIDERS_STATUS_KEY.to_string()],
        "closing the only tab naming a missing provider must withdraw the warning"
    );

    let mut ghost_agent = sample_session("s2", "p1", "feat/y");
    ghost_agent.provider = ProviderKind::new("ghost");
    engine.session_store.create_session(&ghost_agent).unwrap();
    engine.sessions.push(ghost_agent);
    engine.reconcile_missing_providers();
    assert_eq!(drain_poller_warnings(&mut engine).len(), 1);
    engine
        .finish_delete_session_memory("s2")
        .expect("the agent is deleted");
    assert_eq!(
        drain_withdrawals(&mut engine),
        vec![crate::engine::MISSING_PROVIDERS_STATUS_KEY.to_string()],
        "deleting the only agent naming a missing provider must withdraw the warning"
    );
}

/// Every change that writes a provider's name onto a project or an agent is
/// checked against the configured providers in the turn that applies it, so a
/// provider removed since the client looked is never written.
#[test]
fn writing_an_unconfigured_provider_onto_a_project_or_agent_is_refused_in_the_engine() {
    let (mut engine, tmp) = test_engine();
    engine
        .projects
        .push(sample_project("p1", tmp.path().to_str().unwrap()));
    let session = sample_session("s1", "p1", "feat/one");
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);
    let sentence = crate::provider::provider_not_configured("ghost");

    let refused = engine
        .dispatch_project_setting(crate::wire::WireCommand::UpdateProjectProvider {
            project_id: "p1".to_string(),
            provider: Some("ghost".to_string()),
        })
        .expect_err("a project default naming an unconfigured provider");
    assert_eq!(refused.to_string(), sentence);
    assert_eq!(
        engine.project_writes_in_flight, 0,
        "nothing was handed over"
    );

    let refused = engine
        .change_agent_provider("s1", &ProviderKind::new("ghost"))
        .map(|_| ())
        .expect_err("an agent provider naming an unconfigured provider");
    assert_eq!(refused.to_string(), sentence);
    assert_eq!(engine.sessions[0].provider.as_str(), "claude");
}

/// A live tab still running a removed provider under its old name does not own
/// the conversation of the provider that has that name now, so a sibling tab
/// of that provider resumes it.
#[test]
fn a_tab_running_a_removed_provider_does_not_block_resuming_the_new_one_of_that_name() {
    let (mut engine, tmp) = test_engine();
    engine.config.providers.commands.insert(
        "mytool".to_string(),
        ProviderCommandConfig {
            command: "sh".to_string(),
            resume_args: Some(vec!["--continue".to_string()]),
            ..Default::default()
        },
    );
    let mut session = sample_session("s1", "p1", "feat/one");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("claude");
    session.started_providers = vec!["mytool".to_string()];
    let slot = session.slot_tab_id().to_owned();
    engine.sessions.push(session.clone());
    let pty = crate::pty::PtyClient::spawn_with_env("cat", &[], tmp.path(), 24, 80, 100, &[])
        .expect("spawn live cat");
    engine.providers.insert(slot.clone(), pty);
    engine
        .running_provider_pins
        .insert(slot.clone(), ProviderKind::new("mytool"));
    engine.pinned_provider_configs.insert(
        slot.clone(),
        crate::engine::PinnedProviderConfig {
            config: ProviderCommandConfig::default(),
            retired: true,
        },
    );
    engine.agent_tabs.insert(
        TabId::new("tab-mytool"),
        AgentTab {
            id: "tab-mytool".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("mytool"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        },
    );

    let decision = engine.tab_resume_decision(
        &session,
        TabIdRef::new("tab-mytool"),
        &ProviderKind::new("mytool"),
        crate::model::ConversationStart::Resume,
    );
    engine.providers.remove(&slot);
    assert_eq!(decision, crate::model::ConversationStart::Resume);
}

/// The one missing-provider warning names exactly what is missing a provider
/// now: a fix of one of two agents replaces it with one naming the other, an
/// unchanged set says nothing again, and the last fix withdraws it.
#[test]
fn the_missing_provider_warning_follows_the_set_of_things_missing_a_provider() {
    let (mut engine, _tmp) = test_engine();
    for (id, branch) in [("s1", "feat/first-agent"), ("s2", "feat/second-agent")] {
        let mut session = sample_session(id, "p1", branch);
        session.provider = ProviderKind::new("ghost");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
    }
    engine.reconcile_missing_providers();
    let first = drain_poller_warnings(&mut engine);
    let one = engine.sessions[0].display_label();
    let two = engine.sessions[1].display_label();
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(
        first[0].contains(&one) && first[0].contains(&two),
        "{first:?}"
    );

    engine.reconcile_missing_providers();
    assert!(drain_poller_warnings(&mut engine).is_empty(), "unchanged");

    engine
        .change_agent_provider("s1", &ProviderKind::new("codex"))
        .expect("fix s1");
    let second = drain_poller_warnings(&mut engine);
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(
        !second[0].contains(&one) && second[0].contains(&two),
        "the warning must stop naming the fixed agent: {second:?}"
    );

    engine
        .change_agent_provider("s2", &ProviderKind::new("codex"))
        .expect("fix s2");
    assert_eq!(
        drain_withdrawals(&mut engine),
        vec![crate::engine::MISSING_PROVIDERS_STATUS_KEY.to_string()]
    );
}

/// A start-up reopen of an agent whose provider is missing adds no unkeyed
/// warning of its own: the load's keyed warning already names it, and a
/// second warning would replace that one in what waits for the first browser.
#[test]
fn a_startup_reopen_with_a_missing_provider_adds_no_warning_of_its_own() {
    let (mut engine, tmp) = test_engine();
    let mut session = sample_session("s1", "p1", "feat/reopen");
    session
        .workspace
        .as_managed_mut()
        .expect("managed session")
        .worktree_path = tmp.path().to_string_lossy().into_owned();
    session.provider = ProviderKind::new("echo");
    engine.sessions.push(session.clone());
    let mut request = engine.build_agent_launch_request(
        session,
        crate::model::ConversationStart::Fresh,
        (24, 80),
        AgentLaunchKind::StartupAutoReopen,
    );
    assert_eq!(request.replaced_missing_provider.as_deref(), Some("echo"));
    request.provider_config = ProviderCommandConfig {
        command: "cat".to_string(),
        ..Default::default()
    };
    engine
        .apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatch launch");
    let mut warnings = Vec::new();
    let mut ready = false;
    for _ in 0..200 {
        if let Ok(event) = engine.worker_rx.try_recv() {
            ready |= matches!(event, WorkerEvent::AgentLaunchReady(_));
            let reaction = engine.process_worker_event(event);
            collect_warning_statuses(&reaction, &mut warnings);
            if ready {
                break;
            }
            continue;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ready, "launch did not become ready");
    let slot = engine.sessions[0].slot_tab_id().to_owned();
    engine.providers.remove(&slot);
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// Making an extra tab on a missing provider the agent's first tab changes
/// what is missing a provider (the agent now, not a tab of it), so the one
/// warning says so at once, and a later unrelated check repeats nothing.
#[test]
fn making_a_tab_on_a_missing_provider_the_first_tab_updates_the_warning() {
    let (mut engine, _tmp) = test_engine();
    let session = sample_session("s1", "p1", "feat/x");
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);
    let tab = AgentTab {
        id: "tab-1".to_string(),
        session_id: "s1".to_string(),
        provider: ProviderKind::new("ghost"),
        sort_order: 1,
        created_at: chrono::Utc::now(),
    };
    engine.session_store.insert_agent_tab(&tab).unwrap();
    engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
    engine.reconcile_missing_providers();
    let first = drain_poller_warnings(&mut engine);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].starts_with("A tab"), "{first:?}");

    engine.make_tab_first("s1", "tab-1").expect("make it first");
    let moved = drain_poller_warnings(&mut engine);
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(moved[0].starts_with("Agent"), "{moved:?}");

    engine.reconcile_missing_providers();
    assert!(
        drain_poller_warnings(&mut engine).is_empty(),
        "nothing changed since"
    );
}
