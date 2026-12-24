//! Which tabs come back when dux starts, and what each one launches.

use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::model::{AgentSession, ConversationStart, DesiredRunning};
use crate::worker::{AgentLaunchKind, AgentLaunchRequest};

use super::Engine;
use super::conversations::Tracking;

/// One tab the startup reopen brings back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoReopenTab {
    /// The agent the tab belongs to.
    pub session_id: String,
    /// The tab.
    pub tab_id: TabId,
}

impl Engine {
    /// Record whether a tab should be running when dux next starts, and save it.
    pub(crate) fn mark_tab_desired_running(&mut self, tab_id: &TabIdRef, desired: DesiredRunning) {
        let changed = if desired.is_running() {
            self.tabs_wanted_running.insert(tab_id.to_owned())
        } else {
            self.tabs_wanted_running.remove(tab_id)
        };
        if !changed {
            return;
        }
        if let Err(err) = self
            .session_store
            .set_tab_desired_running(tab_id.as_str(), desired)
        {
            crate::logger::error(&format!(
                "failed to persist desired_running for tab {tab_id}: {err:#}"
            ));
        }
    }

    /// Record that the person stopped the agent: neither it nor any of its
    /// tabs returns.
    pub(crate) fn mark_agent_stopped(&mut self, session_id: &str) {
        self.mark_session_desired_running(session_id, DesiredRunning::Stopped);
        for tab in self.tab_ids_for_session(session_id) {
            self.mark_tab_desired_running(&tab, DesiredRunning::Stopped);
        }
    }

    /// The tabs a startup reopen launches, every agent's first tab before the others in strip
    /// order: those that were running and whose agent, project, folder and provider allow it.
    /// An untracked provider returns only in the first tab, and only with `resume_args`.
    /// None of an agent whose folder has not answered yet.
    pub fn auto_reopen_candidates(&self) -> Vec<AutoReopenTab> {
        let mut tabs = self.tabs_allowed_to_reopen();
        tabs.retain(|tab| !self.awaits_agent_start_folder(&tab.session_id));
        tabs
    }

    /// [`Self::auto_reopen_candidates`], with the tabs of agents whose folder
    /// has not answered yet among them.
    pub(super) fn tabs_allowed_to_reopen(&self) -> Vec<AutoReopenTab> {
        if !self.config.ui.auto_reopen_agents {
            return Vec::new();
        }
        let allowed: Vec<&AgentSession> = self
            .sessions
            .iter()
            .filter(|session| self.agent_allows_auto_reopen(session))
            .collect();
        let firsts = allowed
            .iter()
            .map(|session| (*session, session.slot_tab_id().to_owned()));
        let others = allowed.iter().flat_map(|session| {
            self.ordered_tab_ids_for_session(SessionIdRef::new(&session.id))
                .into_iter()
                .filter(|tab| !self.is_slot_tab(session, tab))
                .map(move |tab| (*session, tab))
        });
        firsts
            .chain(others)
            .filter(|(session, tab)| {
                self.tabs_wanted_running.contains(tab) && self.tab_returns_at_startup(session, tab)
            })
            .map(|(session, tab_id)| AutoReopenTab {
                session_id: session.id.clone(),
                tab_id,
            })
            .collect()
    }

    /// The launch that brings `tab` back, decided now, or `None` when its
    /// agent or tab is gone. Build each one right before it is dispatched, so
    /// a tab sees the launches of the tabs before it.
    pub fn auto_reopen_launch_request(
        &self,
        tab: &AutoReopenTab,
        pty_size: (u16, u16),
    ) -> Option<AgentLaunchRequest> {
        let session = self.session_by_id(&tab.session_id)?.clone();
        let provider = if self.is_slot_tab(&session, &tab.tab_id) {
            None
        } else {
            Some(self.agent_tabs.get(&tab.tab_id)?.provider.clone())
        };
        Some(self.build_tab_launch_request(
            tab.tab_id.clone(),
            provider,
            session,
            ConversationStart::Resume,
            pty_size,
            AgentLaunchKind::StartupAutoReopen,
        ))
    }

    /// Whether a launch that waited for its CLI or folders still starts: its tab is still its
    /// agent's, the agent is not being deleted, and a startup reopen still returns.
    pub(super) fn parked_launch_still_wanted(&self, request: &AgentLaunchRequest) -> bool {
        let Some(session) = self.session_by_id(&request.session.id) else {
            return false;
        };
        if self.closing_sessions.contains(&session.id)
            || self
                .owning_session_for_tab(request.tab_id.as_str())
                .as_deref()
                != Some(session.id.as_str())
        {
            return false;
        }
        !matches!(request.kind, AgentLaunchKind::StartupAutoReopen)
            || (!crate::folder_wait::known_gone(std::path::Path::new(session.directory()))
                && self.tab_returns_at_startup(session, &request.tab_id))
    }

    /// Whether the agent, its project and its folder, as dux last saw it, let its
    /// tabs come back.
    fn agent_allows_auto_reopen(&self, session: &AgentSession) -> bool {
        let owner_allows = match &session.workspace {
            crate::model::AgentWorkspace::Managed(managed) => {
                self.project_allows_auto_reopen(&managed.project_id)
            }
            crate::model::AgentWorkspace::External(external) => {
                self.project_allows_auto_reopen(&external.project_id)
            }
            // No project, so nothing to consult and nobody to veto.
            crate::model::AgentWorkspace::Folder(_) => true,
        };
        session.auto_reopen_enabled
            && owner_allows
            && session.status != crate::model::SessionStatus::Exited
            && !crate::folder_wait::known_gone(std::path::Path::new(session.directory()))
    }

    /// Whether the provider `tab` runs lets it come back. One whose CLI dux has not learned
    /// counts as tracked: its launch waits and is asked again.
    fn tab_returns_at_startup(&self, session: &AgentSession, tab: &TabIdRef) -> bool {
        let provider = self.tab_running_provider(session, tab);
        let resolved = crate::config::resolve_provider(&self.config, &provider);
        match self.provider_tracking(&resolved.config) {
            Tracking::Tracked(_) | Tracking::Pending => true,
            Tracking::Untracked => {
                self.is_slot_tab(session, tab) && resolved.config.supports_session_resume()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::conversation::{ConversationId, TabStart};
    use crate::model::{AgentTab, DesiredRunning, ProviderKind};
    use crate::storage::TabConversation;

    use super::super::test_support::{sample_project, sample_session, test_engine_at};
    use super::*;

    /// An engine over `root` whose `copilot` provider dux knows as Copilot,
    /// with agent `s1` in `folder` and the tabs `s1-slot`, `t2` and `t3`, each
    /// with a used conversation named after it, as a restart loads them.
    fn restarted(root: &Path, folder: &Path) -> Engine {
        let mut engine = test_engine_at(root);
        engine.config.ui.auto_reopen_agents = true;
        let config = engine.config.providers.commands["copilot"].clone();
        engine.provider_commands.learn(
            super::super::provider_commands::provider_cli_key(&config).expect("tracked"),
            crate::conversation::recognise::Recognition::Known(crate::conversation::CliIdentity {
                cli: crate::known_cli::copilot::CLI,
                version: crate::conversation::Version::parse("1.0.127").expect("version"),
            }),
        );
        engine
            .projects
            .push(sample_project("p1", folder.to_string_lossy().as_ref()));
        engine.sessions = engine.session_store.load_sessions().expect("agents");
        engine.agent_tabs = engine
            .session_store
            .load_extra_agent_tabs()
            .expect("tabs")
            .into_iter()
            .map(|tab| (TabId::new(tab.id.clone()), tab))
            .collect();
        engine.tabs_wanted_running = engine
            .session_store
            .load_tabs_wanted_running()
            .expect("intent");
        engine
    }

    /// Writes agent `s1` on Copilot in `folder` with its three tabs, each
    /// with a used conversation, and every tab marked running.
    fn three_running_tabs(root: &Path, folder: &Path) {
        let engine = test_engine_at(root);
        let mut session = sample_session("s1", "p1", "feat");
        session.provider = ProviderKind::new("copilot");
        session.auto_reopen_enabled = true;
        session
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = folder.to_string_lossy().to_string();
        engine
            .session_store
            .create_session(&session)
            .expect("the agent");
        for (id, position) in [("t2", 1), ("t3", 2)] {
            engine
                .session_store
                .insert_agent_tab(&AgentTab {
                    id: id.to_string(),
                    session_id: "s1".to_string(),
                    provider: ProviderKind::new("copilot"),
                    sort_order: position,
                    created_at: chrono::Utc::now(),
                })
                .expect("a tab");
        }
        for tab in ["s1-slot", "t2", "t3"] {
            engine
                .session_store
                .put_tab_conversation(&TabConversation {
                    tab_id: tab.to_string(),
                    provider: "copilot".to_string(),
                    cli: "copilot".to_string(),
                    conversation_id: Some(format!("conv-{tab}")),
                    used: true,
                    continue_once: false,
                })
                .expect("its conversation");
            engine
                .session_store
                .set_tab_desired_running(tab, DesiredRunning::Running)
                .expect("running");
        }
    }

    /// Builds and dispatches each candidate in turn, as both surfaces do, and
    /// answers what each launch decided and whether it started.
    fn reopen_all(engine: &mut Engine) -> Vec<(String, TabStart, bool)> {
        let mut started = Vec::new();
        for tab in engine.auto_reopen_candidates() {
            let request = engine
                .auto_reopen_launch_request(&tab, (24, 80))
                .expect("a request");
            let start = request.plan.start.clone();
            let reaction = engine
                .apply(super::super::Command::DispatchAgentLaunch {
                    request: Box::new(request),
                })
                .expect("dispatched");
            let launched = matches!(
                reaction,
                super::super::EventReaction::DispatchAgentLaunchView(ref view) if view.launched
            );
            started.push((tab.tab_id.into_string(), start, launched));
        }
        started
    }

    /// Lets every dispatched launch land, as the event loop would.
    fn land_launches(engine: &mut Engine, count: usize) {
        let mut landed = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while landed < count {
            assert!(
                std::time::Instant::now() < deadline,
                "the launches never landed"
            );
            match engine.worker_rx.try_recv() {
                Ok(event) => {
                    if matches!(event, crate::worker::WorkerEvent::AgentLaunchReady(_)) {
                        landed += 1;
                    }
                    let _ = engine.process_worker_event(event);
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
    }

    fn reopened(tab: &str) -> TabStart {
        TabStart::Reopen(ConversationId::parse(&format!("conv-{tab}")).expect("id"))
    }

    #[test]
    fn every_running_tab_returns_with_its_own_conversation_and_a_stopped_one_does_not() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());

        let mut engine = restarted(root.path(), folder.path());
        assert_eq!(
            reopen_all(&mut engine),
            vec![
                ("s1-slot".to_string(), reopened("s1-slot"), true),
                ("t2".to_string(), reopened("t2"), true),
                ("t3".to_string(), reopened("t3"), true),
            ]
        );
        land_launches(&mut engine, 3);
        assert!(engine.kill_tab_runtime("t2").killed, "a stop on purpose");
        // A crash: nothing else is cleared before the next start.
        drop(engine);

        let mut engine = restarted(root.path(), folder.path());
        assert_eq!(
            reopen_all(&mut engine),
            vec![
                ("s1-slot".to_string(), reopened("s1-slot"), true),
                ("t3".to_string(), reopened("t3"), true),
            ],
            "the stopped tab stays stopped while its running neighbours return"
        );
    }

    /// Stopping an agent that no longer runs, as after a crash, still means
    /// none of its tabs comes back, whichever stop it is, the server's stop of
    /// the agent's first tab included.
    #[test]
    fn stopping_an_agent_that_no_longer_runs_keeps_its_tabs_from_returning() {
        for stop in ["detach", "force", "first tab"] {
            let root = crate::test_scratch::ScratchDir::new();
            let folder = tempfile::tempdir().expect("folder");
            three_running_tabs(root.path(), folder.path());
            let mut engine = restarted(root.path(), folder.path());
            match stop {
                "detach" => assert!(matches!(
                    engine.begin_detach_session("s1"),
                    super::super::DetachSessionOutcome::NotRunning { .. }
                )),
                "force" => assert!(matches!(
                    engine.force_detach_session("s1"),
                    super::super::ForceDetachOutcome::NotRunning { .. }
                )),
                _ => {
                    let said = engine
                        .apply_wire(crate::wire::WireCommand::KillSessionPty {
                            session_id: "s1".to_string(),
                        })
                        .expect("answered")
                        .status
                        .expect("a status")
                        .message;
                    assert!(said.contains("is not running"), "{said}");
                }
            }
            drop(engine);

            let engine = restarted(root.path(), folder.path());
            assert_eq!(engine.auto_reopen_candidates(), Vec::new(), "{stop}");
        }
    }

    /// Stopping a tab that no longer runs, as after a crash, keeps it from
    /// returning while its running neighbours still do, and says so.
    #[test]
    fn stopping_a_tab_that_no_longer_runs_keeps_it_from_returning() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        let said = engine
            .apply_wire(crate::wire::WireCommand::StopAgentTab {
                session_id: "s1".to_string(),
                tab_id: "t2".to_string(),
            })
            .expect("answered")
            .status
            .expect("a status")
            .message;
        drop(engine);

        let engine = restarted(root.path(), folder.path());
        let returning: Vec<String> = engine
            .auto_reopen_candidates()
            .into_iter()
            .map(|tab| tab.tab_id.into_string())
            .collect();
        assert_eq!(returning, ["s1-slot", "t3"]);
        assert_eq!(
            said,
            "The Copilot 2 tab is not running. It stays stopped, and it does not come back \
             when dux starts again."
        );
    }

    #[test]
    fn a_tab_started_by_hand_is_marked_running_when_its_launch_lands() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        for tab in ["s1-slot", "t2", "t3"] {
            engine.mark_tab_desired_running(TabIdRef::new(tab), DesiredRunning::Stopped);
        }
        let request = engine
            .dormant_tab_launch_request("t2", (24, 80))
            .expect("a request");
        engine
            .apply(super::super::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatched");
        land_launches(&mut engine, 1);
        assert_eq!(
            engine
                .session_store
                .load_tabs_wanted_running()
                .expect("intent"),
            std::collections::HashSet::from([TabId::new("t2")]),
            "an extra tab returns too"
        );
    }

    #[test]
    fn of_two_tabs_with_one_conversation_the_first_gets_it_and_the_other_names_it() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "t3".to_string(),
                provider: "copilot".to_string(),
                cli: "copilot".to_string(),
                conversation_id: Some("conv-t2".to_string()),
                used: true,
                continue_once: false,
            })
            .expect("picked in both");

        let started = reopen_all(&mut engine);
        assert_eq!(started[1], ("t2".to_string(), reopened("t2"), true));
        let (tab, start, launched) = &started[2];
        assert_eq!(tab, "t3");
        assert!(!launched, "nothing starts in the second tab");
        assert!(
            matches!(start, TabStart::Blocked(blocked) if blocked.tab_id == "t2"),
            "{start:?}"
        );
        assert!(
            engine.tab_run_verdict("t3").is_some(),
            "the blocked tab shows its card"
        );
    }

    #[test]
    fn nothing_returns_with_the_setting_off_or_refused_by_the_project_or_the_agent() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let refusals: [fn(&mut Engine); 3] = [
            |engine| engine.config.ui.auto_reopen_agents = false,
            |engine| engine.projects[0].auto_reopen_agents = Some(false),
            |engine| engine.sessions[0].auto_reopen_enabled = false,
        ];
        for refuse in refusals {
            let mut engine = restarted(root.path(), folder.path());
            assert_eq!(
                engine.auto_reopen_candidates().len(),
                3,
                "allowed, all three"
            );
            refuse(&mut engine);
            assert_eq!(engine.auto_reopen_candidates(), Vec::new());
        }
    }

    #[test]
    fn an_untracked_provider_returns_only_in_the_first_tab() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        // Claude with its tracking turned off, and its `resume_args`.
        engine
            .config
            .providers
            .commands
            .get_mut("claude")
            .expect("claude")
            .track_conversations = Some(false);
        engine.sessions[0].provider = ProviderKind::new("claude");
        for tab in engine.agent_tabs.values_mut() {
            tab.provider = ProviderKind::new("claude");
        }
        assert_eq!(
            engine.auto_reopen_candidates(),
            vec![AutoReopenTab {
                session_id: "s1".to_string(),
                tab_id: TabId::new("s1-slot"),
            }]
        );
    }

    #[test]
    fn every_tracked_cli_returns_each_tab_with_its_own_conversation() {
        use crate::known_cli::KnownCli;
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        for &cli in KnownCli::ALL {
            let mut engine = restarted(root.path(), folder.path());
            let name = cli.as_str();
            // The test command's `-c` would read as Claude's "continue", which
            // turns tracking off; nothing here is started.
            let entry = engine
                .config
                .providers
                .commands
                .get_mut(name)
                .expect("configured");
            entry.args.clear();
            let config = entry.clone();
            engine.provider_commands.learn(
                super::super::provider_commands::provider_cli_key(&config).expect("tracked"),
                crate::conversation::recognise::Recognition::Known(
                    crate::conversation::CliIdentity {
                        cli,
                        version: cli
                            .first_tracked_version()
                            .expect("every CLI in the list keeps conversations"),
                    },
                ),
            );
            engine.sessions[0].provider = ProviderKind::new(name);
            for tab in engine.agent_tabs.values_mut() {
                tab.provider = ProviderKind::new(name);
            }
            for tab in ["s1-slot", "t2", "t3"] {
                engine
                    .session_store
                    .put_tab_conversation(&TabConversation {
                        tab_id: tab.to_string(),
                        provider: name.to_string(),
                        cli: name.to_string(),
                        conversation_id: Some(format!("conv-{tab}")),
                        used: true,
                        continue_once: false,
                    })
                    .expect("its conversation");
            }

            let starts: Vec<(String, TabStart)> = engine
                .auto_reopen_candidates()
                .iter()
                .map(|tab| {
                    let request = engine
                        .auto_reopen_launch_request(tab, (24, 80))
                        .expect("a request");
                    (tab.tab_id.to_string(), request.plan.start)
                })
                .collect();
            assert_eq!(
                starts,
                ["s1-slot", "t2", "t3"]
                    .map(|tab| (tab.to_string(), reopened(tab)))
                    .to_vec(),
                "{name}"
            );
        }
    }

    #[test]
    fn a_tab_that_waited_for_its_cli_does_not_start_once_the_cli_is_untracked() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        // Named like Copilot and not asked about yet, so every tab waits.
        let mut config = engine.config.providers.commands["copilot"].clone();
        config.command = "copilot".to_string();
        engine
            .config
            .providers
            .commands
            .insert("copilot".to_string(), config.clone());
        assert_eq!(engine.auto_reopen_candidates().len(), 3, "all three wait");
        let parked = reopen_all(&mut engine);
        assert!(
            parked.iter().all(|(_, _, launched)| *launched),
            "{parked:?}"
        );

        // Too old to track, and Copilot has no `resume_args`.
        let generation = engine.provider_commands.generation();
        let answer = std::collections::HashMap::from([(
            super::super::provider_commands::provider_cli_key(&config).expect("key"),
            crate::conversation::recognise::Recognition::Known(crate::conversation::CliIdentity {
                cli: crate::known_cli::copilot::CLI,
                version: crate::conversation::Version::parse("1.0.100").expect("version"),
            }),
        )]);
        let _ = engine.process_provider_commands_checked(
            generation,
            std::collections::HashMap::new(),
            answer,
        );
        for tab in ["s1-slot", "t2", "t3"] {
            assert!(!engine.tab_is_live(TabIdRef::new(tab)), "{tab} started");
        }
    }

    #[test]
    fn of_two_tabs_with_one_conversation_that_waited_for_the_cli_one_gets_it() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let mut engine = restarted(root.path(), folder.path());
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: "t3".to_string(),
                provider: "copilot".to_string(),
                cli: "copilot".to_string(),
                conversation_id: Some("conv-t2".to_string()),
                used: true,
                continue_once: false,
            })
            .expect("picked in both");
        // Named like Copilot and not asked about yet, so every tab waits.
        let mut config = engine.config.providers.commands["copilot"].clone();
        config.command = "copilot".to_string();
        engine
            .config
            .providers
            .commands
            .insert("copilot".to_string(), config.clone());
        let parked = reopen_all(&mut engine);
        assert!(
            parked.iter().all(|(_, _, launched)| *launched),
            "{parked:?}"
        );

        let generation = engine.provider_commands.generation();
        let answer = std::collections::HashMap::from([(
            super::super::provider_commands::provider_cli_key(&config).expect("key"),
            crate::conversation::recognise::Recognition::Known(crate::conversation::CliIdentity {
                cli: crate::known_cli::copilot::CLI,
                version: crate::conversation::Version::parse("1.0.127").expect("version"),
            }),
        )]);
        let _ = engine.process_provider_commands_checked(
            generation,
            std::collections::HashMap::new(),
            answer,
        );
        assert!(engine.tab_is_live(TabIdRef::new("t2")), "t2 opens it");
        assert!(!engine.tab_is_live(TabIdRef::new("t3")), "t3 does not");
        let verdict = engine.tab_run_verdict("t3").expect("t3 shows its card");
        assert!(
            matches!(
                &verdict.ending,
                crate::tab_verdict::TabRunEnding::ConversationBlocked { blocked }
                    if blocked.tab_id == "t2"
            ),
            "{:?}",
            verdict.ending
        );
    }

    #[test]
    fn an_agent_running_in_a_released_database_returns_after_the_update() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        // The agent table as dux 0.6.0 left it, with no tabs.
        let conn = rusqlite::Connection::open(root.path().join("sessions.sqlite3")).expect("open");
        conn.execute_batch(
            "create table agent_sessions (
                id text primary key, project_id text not null, provider text not null,
                source_branch text not null, branch_name text not null,
                worktree_path text not null, title text, project_path text,
                status text not null, created_at text not null, updated_at text not null,
                started_providers text not null default '[]',
                desired_running integer not null default 0,
                auto_reopen_enabled integer not null default 1);",
        )
        .expect("the 0.6.0 schema");
        for (id, running) in [("ran", 1), ("stopped", 0)] {
            conn.execute(
                "insert into agent_sessions (id, project_id, provider, source_branch, \
                 branch_name, worktree_path, status, created_at, updated_at, \
                 started_providers, desired_running) \
                 values (?1, 'p1', 'claude', 'main', ?1, ?2, 'active', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '[\"claude\"]', ?3)",
                rusqlite::params![id, folder.path().to_string_lossy(), running],
            )
            .expect("an agent from 0.6.0");
        }
        drop(conn);

        let engine = restarted(root.path(), folder.path());
        let first = engine
            .session_by_id("ran")
            .expect("the agent")
            .slot_tab_id()
            .to_owned();
        assert_eq!(
            engine.auto_reopen_candidates(),
            vec![AutoReopenTab {
                session_id: "ran".to_string(),
                tab_id: first,
            }]
        );
    }

    /// A startup reopen waits for dux to learn its CLI, and the agent's folder
    /// goes meanwhile: the launch is dropped instead of starting without it.
    #[test]
    fn a_waiting_reopen_is_dropped_when_its_folder_goes() {
        let root = crate::test_scratch::ScratchDir::new();
        let folder = tempfile::tempdir().expect("folder");
        three_running_tabs(root.path(), folder.path());
        let engine = restarted(root.path(), folder.path());
        let tab = engine.auto_reopen_candidates().remove(0);
        let request = engine
            .auto_reopen_launch_request(&tab, (24, 80))
            .expect("a request");
        assert!(engine.parked_launch_still_wanted(&request));
        folder.close().expect("the folder goes");
        let session = engine.session_by_id("s1").expect("agent");
        let _ = crate::folder_wait::place_now(Path::new(session.directory()));
        assert!(!engine.parked_launch_still_wanted(&request));
    }
}
