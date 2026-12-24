//! The engine's half of the attachment guard: what each destructive change
//! would cut off, and the one reservation every surface's change goes
//! through before it acts.
//!
//! A surface's [`Command`] is reserved in [`Engine::guard_command`]; a web
//! request dispatched straight to an engine method, in [`Engine::guard_wire`];
//! a terminal UI gesture that calls an engine method directly reserves at the
//! gesture ([`Engine::reserve_destruction`]).
//!
//! Who is asking comes from [`Engine::dispatch_policy`]: the web sets it
//! around every request it dispatches, and `None` is the terminal UI, whose
//! own attachments are then the exempt ones.

use super::{ClosingShell, Command, Engine};
use crate::attachments::{Attachments, Blocker, Life, Policy, Scope, TargetKind};
use crate::model::TerminalOwner;
use crate::wire::WireCommand;

/// A destructive change refused because somebody else is in the way of what
/// it would end. Nothing was changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    /// Who is in the way of each thing the change would end.
    pub blockers: Vec<Blocker>,
}

impl std::fmt::Display for Attached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let who: Vec<String> = self.blockers.iter().map(Blocker::describe).collect();
        write!(
            f,
            "{}: {}. dux did not go ahead, so nothing was changed. {}, or ask again and say \
             to go ahead over everybody listed.",
            crate::attachments::in_the_way_lead(&self.blockers),
            who.join("; "),
            crate::attachments::in_the_way_advice(
                &self.blockers,
                crate::attachments::AskedFrom::Device,
            ),
        )
    }
}

impl std::error::Error for Attached {}

/// A reservation that ends when dropped, for a change with no operation record;
/// one tied to a record ends with the record, and dropping this leaves it.
#[must_use = "the reservation ends when this is dropped"]
#[derive(Debug)]
pub struct Reservation {
    held: Option<(Attachments, u64)>,
}

impl Reservation {
    /// The change's work runs on under the status key `key`: keep the reservation
    /// until that key's final lands, or the spinner's ceiling passes.
    pub fn until_final(mut self, key: &str) {
        if let Some((attachments, id)) = self.held.take() {
            attachments.hand_to_key(
                id,
                key,
                std::time::Instant::now() + crate::statusline::BUSY_LIVE_CEILING,
            );
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some((attachments, id)) = self.held.take() {
            attachments.release(id);
        }
    }
}

impl Engine {
    /// What deleting, stopping or restarting agent `session_id` would end:
    /// its tabs, its own terminals, and anything attached to it.
    pub fn agent_scope(&self, session_id: &str) -> Scope {
        let mut scope = Scope::default();
        self.add_agent(&mut scope, session_id);
        scope
    }

    /// What removing project `project_id` would end: every agent in it, as
    /// [`Self::agent_scope`], and its own terminals and their rows.
    pub fn project_scope(&self, project_id: &str) -> Scope {
        let mut scope = Scope::default();
        let agents: Vec<String> = self
            .sessions
            .iter()
            .filter(|session| session.project_id() == Some(project_id))
            .map(|session| session.id.clone())
            .collect();
        for agent in agents {
            self.add_agent(&mut scope, &agent);
        }
        let owner = TerminalOwner::Project(project_id.to_string());
        scope.ptys.extend(self.terminal_ids_owned_by(&owner));
        scope.terminal_rows.extend(
            self.terminal_rows
                .iter()
                .filter(|(_, row)| row.owner == owner)
                .map(|(id, _)| id.clone()),
        );
        scope
    }

    /// The other running agents that starting `session_id` would end.
    pub fn launch_conflict_scope(&self, session_id: &str) -> Scope {
        let mut scope = Scope::default();
        let Some(starting) = self.session_by_id(session_id) else {
            return scope;
        };
        let conflicting: Vec<String> = self
            .sessions
            .iter()
            .filter(|other| {
                Self::start_would_stop(starting, other)
                    && self
                        .tab_ids_for_session(&other.id)
                        .iter()
                        .any(|tab| self.providers.contains_key(tab))
            })
            .map(|other| other.id.clone())
            .collect();
        for other in conflicting {
            self.add_agent(&mut scope, &other);
        }
        scope
    }

    /// What closing one tab or one terminal would end.
    pub fn pty_scope(pty_id: &str) -> Scope {
        Scope {
            ptys: [pty_id.to_string()].into(),
            ..Scope::default()
        }
    }

    /// What closing terminal row `row_id` would end: every tab of it, and
    /// anything attached to the row, through a tab that has closed since too.
    pub fn terminal_row_scope(&self, row_id: &str) -> Scope {
        Scope {
            ptys: self
                .terminal_rows
                .get(row_id)
                .map_or_else(Default::default, |row| row.tabs.iter().cloned().collect()),
            terminal_rows: [row_id.to_string()].into(),
            ..Scope::default()
        }
    }

    /// What ending one tab or terminal is judged against: its whole row, since a
    /// device with any part of a row open is attached to all of it. Only the pty
    /// is reserved ([`Self::reserve_destruction_judging`]), so the rest of the
    /// row keeps taking attaches.
    pub fn pty_row_scope(&self, pty_id: &str) -> Scope {
        match self.pty_row(pty_id) {
            crate::pty_owners::RowKey::Agent(session_id) => {
                let mut scope = self.agent_scope(&session_id);
                scope.ptys.insert(pty_id.to_string());
                scope
            }
            crate::pty_owners::RowKey::Terminal(row_id) => {
                let mut scope = self.terminal_row_scope(&row_id);
                scope.ptys.insert(pty_id.to_string());
                scope
            }
        }
    }

    fn add_agent(&self, scope: &mut Scope, session_id: &str) {
        scope.agents.insert(session_id.to_string());
        scope.ptys.extend(
            self.tab_ids_for_session(session_id)
                .into_iter()
                .map(|tab| tab.as_str().to_string()),
        );
        scope
            .ptys
            .extend(self.terminal_ids_owned_by(&TerminalOwner::Session(session_id.to_string())));
    }

    fn terminal_ids_owned_by(&self, owner: &TerminalOwner) -> Vec<String> {
        self.companion_terminals
            .iter()
            .filter(|(_, terminal)| &terminal.owner == owner)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Reserve `scope` against new attachments until the change ends: the record
    /// being dispatched finishes, or, with none, the reservation is dropped.
    ///
    /// # Errors
    ///
    /// [`Attached`] naming whoever else is attached, unless the asker forced it.
    pub fn reserve_destruction(&self, scope: Scope) -> Result<Reservation, Attached> {
        self.reserve_destruction_judging(&scope.clone(), scope)
    }

    /// [`Self::reserve_destruction`] for a change refused over anybody attached
    /// to `judged` that reserves only `scope`
    /// ([`Attachments::reserve_judging`]).
    ///
    /// # Errors
    ///
    /// [`Attached`] naming whoever else is attached, unless the asker forced it.
    pub fn reserve_destruction_judging(
        &self,
        judged: &Scope,
        scope: Scope,
    ) -> Result<Reservation, Attached> {
        let policy = self.dispatch_policy.clone().unwrap_or_else(|| Policy {
            requester: Some(crate::attachments::TERMINAL_UI_CONNECTION.to_string()),
            force: false,
            accepted: None,
            asker: crate::attachments::Asker::TerminalUi,
        });
        let watch = self
            .operation_in_dispatch
            .as_deref()
            .and_then(|id| self.operations.watch(id));
        let life = match &watch {
            Some(watch) => Life::Record(watch.clone()),
            None => Life::Released,
        };
        let id = self
            .attachments
            .reserve_judging(judged, scope, &policy, life, std::time::Instant::now())
            .map_err(|blockers| Attached { blockers })?;
        Ok(Reservation {
            held: watch.is_none().then(|| (self.attachments.clone(), id)),
        })
    }

    /// Reserve `scope`, or answer `None` for an empty one that guards nothing.
    fn reserve_nonempty(&self, scope: Scope) -> Result<Option<Reservation>, Attached> {
        if scope.is_empty() {
            return Ok(None);
        }
        self.reserve_destruction(scope).map(Some)
    }

    /// The reservation for a guarded [`Command`], or `None` for any other.
    pub(crate) fn guard_command(&self, command: &Command) -> Result<Option<Reservation>, Attached> {
        let scope = match command {
            Command::BeginDeleteSession { session_id, .. } => self.agent_scope(session_id),
            Command::RemoveProject { project_id, .. }
            | Command::DeleteProject { project_id, .. } => self.project_scope(project_id),
            Command::DeleteTerminal { terminal_id, .. } => {
                return self
                    .reserve_destruction_judging(
                        &self.pty_row_scope(terminal_id),
                        Self::pty_scope(terminal_id),
                    )
                    .map(Some);
            }
            Command::DeleteTerminalRow { row_id, .. } => self.terminal_row_scope(row_id),
            Command::DispatchAgentLaunch { request } => {
                return self.reserve_nonempty(self.launch_conflict_scope(&request.session.id));
            }
            Command::PersistProject { action, .. } => match action.as_ref() {
                crate::engine::ProjectPersistenceAction::Remove { project_id, .. } => {
                    self.project_scope(project_id)
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        self.reserve_destruction(scope).map(Some)
    }

    /// The reservation for a guarded [`WireCommand`] the web dispatches to an
    /// engine method rather than as a [`Command`], or `None` for any other.
    pub(crate) fn guard_wire(
        &self,
        command: &WireCommand,
    ) -> Result<Option<Reservation>, Attached> {
        let scope = match command {
            WireCommand::DetachAgent { session_id, .. }
            | WireCommand::KillSessionPty { session_id } => self.agent_scope(session_id),
            // A start stops another agent on the same working copy; a forced one also
            // ends this agent's own run.
            WireCommand::ReconnectSession { session_id, force } => {
                let mut scope = self.launch_conflict_scope(session_id);
                if *force {
                    scope.extend(self.agent_scope(session_id));
                }
                return self.reserve_nonempty(scope);
            }
            WireCommand::CloseAgentTab { tab_id, .. }
            | WireCommand::StopAgentTab { tab_id, .. } => {
                return self
                    .reserve_destruction_judging(
                        &self.pty_row_scope(tab_id),
                        Self::pty_scope(tab_id),
                    )
                    .map(Some);
            }
            WireCommand::RecreateWorkingCopy {
                session_id,
                restart_tabs: true,
            } => {
                return self.reserve_nonempty(self.recreate_restart_scope(session_id));
            }
            WireCommand::StopProgramsAndDeleteWorktree { target } => {
                let (judged, ended) = self.stopped_programs_scopes(&target.programs);
                if judged.is_empty() {
                    return Ok(None);
                }
                return self.reserve_destruction_judging(&judged, ended).map(Some);
            }
            _ => return Ok(None),
        };
        self.reserve_destruction(scope).map(Some)
    }

    /// What stopping `programs` is judged against, the whole row each runs
    /// under, and what it ends: the tab or terminal whose own process (its
    /// session's leader) is among them.
    pub fn stopped_programs_scopes(
        &self,
        programs: &[crate::folder_programs::NamedProgram],
    ) -> (Scope, Scope) {
        let mut judged = Scope::default();
        let mut ended = Scope::default();
        for program in programs {
            let Some((pty, row)) = self.process_session_row(&program.process_session()) else {
                continue;
            };
            judged.extend(match &row {
                crate::pty_owners::RowKey::Agent(session_id) => self.agent_scope(session_id),
                crate::pty_owners::RowKey::Terminal(row_id) => self.terminal_row_scope(row_id),
            });
            if let Some(pty) = pty {
                judged.ptys.insert(pty.clone());
                if program.pid == program.session {
                    ended.ptys.insert(pty);
                }
            }
        }
        (judged, ended)
    }

    /// What a recreate asked to restart its tabs would stop: the running tabs
    /// [`Engine::recreate_restart_targets`] names.
    pub fn recreate_restart_scope(&self, session_id: &str) -> Scope {
        Scope {
            ptys: self
                .recreate_restart_targets(session_id)
                .into_iter()
                .map(|(tab, _)| tab.as_str().to_string())
                .collect(),
            ..Scope::default()
        }
    }

    /// Everybody but the terminal UI attached to anything in this workspace:
    /// who quitting the terminal UI would cut off.
    pub fn attached_elsewhere(&self) -> Vec<Blocker> {
        self.attachments.blockers(
            &self.workspace_scope(),
            Some(crate::attachments::TERMINAL_UI_CONNECTION),
            std::time::Instant::now(),
        )
    }

    /// The terminal UI is quitting over `accepted`: nobody can attach to anything
    /// until the process has gone.
    ///
    /// # Errors
    ///
    /// [`Attached`] with everybody attached now, when somebody else has attached since.
    pub fn reserve_quit(&self, accepted: &[Blocker]) -> Result<(), Attached> {
        self.attachments
            .reserve_accepting(
                self.workspace_scope(),
                Some(crate::attachments::TERMINAL_UI_CONNECTION),
                accepted,
                Life::Released,
                std::time::Instant::now(),
            )
            .map(|_| ())
            .map_err(|blockers| Attached { blockers })
    }

    /// `blockers` with every name a dialog shows resolved; a terminal this engine
    /// no longer has is named by its id.
    pub fn attached_entries(
        &self,
        blockers: &[Blocker],
    ) -> Vec<crate::attached_prose::AttachedEntry> {
        blockers
            .iter()
            .map(|blocker| {
                let target = &blocker.target;
                let agent = target
                    .agent
                    .as_deref()
                    .and_then(|id| self.sessions.iter().find(|session| session.id == id));
                let label = match target.kind {
                    TargetKind::Tab => agent.and_then(|session| {
                        self.tab_prose_label(
                            crate::ids::SessionIdRef::new(&session.id),
                            crate::ids::TabIdRef::new(&target.id),
                        )
                    }),
                    TargetKind::Terminal => self
                        .companion_terminals
                        .get(&target.id)
                        .map(|terminal| terminal.label.clone())
                        .or_else(|| match self.closing_state(&target.id) {
                            Some(ClosingShell::Terminal(terminal)) => Some(terminal.label.clone()),
                            Some(ClosingShell::Tab(_)) | None => None,
                        }),
                };
                let target_is_id = label.is_none();
                crate::attached_prose::AttachedEntry {
                    device: blocker
                        .device
                        .as_deref()
                        .and_then(crate::device_label::short_device_label),
                    surface: blocker.surface,
                    address: blocker.address.clone(),
                    verified: blocker.verified,
                    driving: blocker.driving,
                    target_kind: target.kind,
                    target_is_id,
                    target_label: label.unwrap_or_else(|| target.id.clone()),
                    agent_label: agent.map(super::super::model::AgentSession::display_label),
                }
            })
            .collect()
    }

    fn workspace_scope(&self) -> Scope {
        let mut scope = Scope::default();
        for session in &self.sessions {
            self.add_agent(&mut scope, &session.id);
        }
        scope.ptys.extend(self.companion_terminals.keys().cloned());
        scope
            .terminal_rows
            .extend(self.terminal_rows.iter().map(|(id, _)| id.clone()));
        scope
    }
}

#[cfg(test)]
mod tests {
    use crate::attachments::{ConnectionFacts, Surface, Target, TargetKind};
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::TabId;
    use crate::wire::WireCommand;

    /// `id`, a browser at `address` that drove `target`'s row and lost its
    /// connection while it was looking at `target`: in the way of a change to
    /// the row for the presence grace, with no socket open and nobody driving
    /// the row. A device that drives a row is in the way too, but only of a
    /// change from a device the row guard refuses first.
    fn lost_while_looked_at(
        engine: &crate::engine::Engine,
        id: &str,
        device: Option<&str>,
        address: &str,
        target: Target,
    ) {
        engine.attachments.register(
            id,
            ConnectionFacts {
                surface: Surface::Browser,
                device: device.map(str::to_string),
                address: Some(address.parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        engine.attachments.lose_a_driver(
            id,
            target,
            std::time::Instant::now(),
            std::time::Duration::from_secs(300),
        );
    }

    /// Starting an agent stops any other agent running in the same folder, so
    /// the start is refused, naming who, while a device that was looking at
    /// that other agent has just lost its connection, forced or not; the other
    /// agent keeps running. A new tab of the agent starts it too, so its create
    /// is refused as that refusal and leaves no tab behind.
    #[test]
    fn a_start_that_would_stop_a_watched_agent_in_the_same_folder_is_refused() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let shared = tmp.path().join("shared-folder");
        std::fs::create_dir_all(&shared).unwrap();
        for id in ["s1", "s2"] {
            let mut session = sample_session(id, "p1", id);
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = shared.to_string_lossy().to_string();
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        let args = vec!["-c".to_string(), "sleep 30".to_string()];
        let running = crate::pty::PtyClient::spawn("/bin/sh", &args, &shared, 24, 80, 100)
            .expect("spawn the running agent");
        engine.providers.insert(TabId::new("s2-slot"), running);
        lost_while_looked_at(
            &engine,
            "e1",
            Some("Firefox"),
            "192.168.1.5",
            Target {
                kind: TargetKind::Tab,
                id: "s2-slot".to_string(),
                agent: Some("s2".to_string()),
            },
        );

        for force in [false, true] {
            let refused = match engine.apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force,
            }) {
                Ok(_) => panic!("the start went ahead (force: {force})"),
                Err(refused) => refused.to_string(),
            };
            assert!(refused.contains("192.168.1.5"), "{refused}");
            assert!(
                refused.contains("Take it over on this device, or wait for them"),
                "{refused}"
            );
        }
        assert!(engine.providers.contains_key(&TabId::new("s2-slot")));

        let tabs = engine.session_store.count_agent_tabs("s1").unwrap();
        let refused = engine
            .create_tab("s1", crate::model::ProviderKind::new("codex"), (24, 80))
            .expect_err("a new tab would stop the watched agent too");
        assert_eq!(
            crate::answer::reason_of(&refused).reason,
            crate::answer::Reason::Attached,
            "{refused}"
        );
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), tabs);
        assert!(engine.providers.contains_key(&TabId::new("s2-slot")));
    }

    /// A blocker as a dialog names it: the device by its short label, the tab
    /// by the label its strip shows and the agent by its name; a terminal this
    /// engine no longer has is named by its id rather than dropped.
    #[test]
    fn a_blocker_is_named_by_its_device_tab_and_agent_labels() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine
            .sessions
            .push(sample_session("s1", "p1", "feat/login"));
        let blocker = |kind, id: &str, agent: Option<&str>| crate::attachments::Blocker {
            surface: Surface::Browser,
            device: Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"
                    .to_string(),
            ),
            address: Some("100.64.0.2".to_string()),
            verified: true,
            driving: false,
            target: Target {
                kind,
                id: id.to_string(),
                agent: agent.map(str::to_string),
            },
        };

        let entries = engine.attached_entries(&[
            blocker(TargetKind::Tab, "s1-slot", Some("s1")),
            blocker(TargetKind::Terminal, "gone-terminal", None),
        ]);

        assert_eq!(entries[0].device.as_deref(), Some("Chrome on macOS"));
        assert_eq!(entries[0].target_label, "Claude");
        assert_eq!(entries[0].agent_label.as_deref(), Some("s1-title"));
        assert_eq!(entries[1].target_label, "gone-terminal");
        assert_eq!(entries[1].agent_label, None);
    }

    /// An engine with agent `s1` (a real working copy), one of its terminals,
    /// a standalone terminal, and a browser `e1` that lost its connection while
    /// looking at the agent's first tab, and at nothing else.
    fn engine_with_a_watched_agent_and_terminals() -> (
        crate::engine::Engine,
        crate::test_scratch::ScratchDir,
        tempfile::TempDir,
        String,
        String,
    ) {
        let (mut engine, tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree");
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat/login");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (companion, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("the agent's terminal");
        let (standalone, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("a standalone terminal");
        lost_while_looked_at(
            &engine,
            "e1",
            Some("Firefox"),
            "192.168.1.5",
            Target {
                kind: TargetKind::Tab,
                id: "s1-slot".to_string(),
                agent: Some("s1".to_string()),
            },
        );
        (engine, tmp, worktree, companion, standalone)
    }

    fn close_terminal(
        engine: &mut crate::engine::Engine,
        terminal_id: &str,
        policy: Option<crate::attachments::Policy>,
    ) -> Result<(), String> {
        engine.dispatch_policy = policy;
        let outcome = engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: terminal_id.to_string(),
                force: false,
            })
            .map(|_| ())
            .map_err(|refused| refused.to_string());
        engine.dispatch_policy = None;
        outcome
    }

    /// A device in the way of any part of an agent's row is in the way of the
    /// whole row: closing the agent's terminal from elsewhere is refused naming
    /// the device that was looking only at the agent's tab, exactly as stopping
    /// the agent is; the asking device is exempt, and forcing goes ahead.
    #[test]
    fn closing_an_agents_terminal_is_judged_against_the_whole_row() {
        let (mut engine, _tmp, _worktree, companion, _) =
            engine_with_a_watched_agent_and_terminals();

        let refused = close_terminal(&mut engine, &companion, None).expect_err("refused");
        assert!(refused.contains("192.168.1.5"), "{refused}");
        assert!(engine.companion_terminals.contains_key(&companion));

        let asking = crate::attachments::Policy {
            requester: Some("e1".to_string()),
            force: false,
            accepted: None,
            asker: crate::attachments::Asker::Nobody,
        };
        close_terminal(&mut engine, &companion, Some(asking)).expect("the asker is exempt");
        assert!(!engine.companion_terminals.contains_key(&companion));

        let (companion, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("another terminal");
        let forced = crate::attachments::Policy {
            requester: None,
            force: true,
            accepted: None,
            asker: crate::attachments::Asker::Nobody,
        };
        close_terminal(&mut engine, &companion, Some(forced)).expect("forced");
        assert!(!engine.companion_terminals.contains_key(&companion));
    }

    /// A device in the way of one tab of a row of terminals is in the way of
    /// the whole row: closing another tab of it, or the row, is refused naming
    /// that device and nothing closes; forcing goes ahead.
    #[test]
    fn closing_a_tab_or_a_whole_terminal_row_is_judged_against_every_tab_of_it() {
        let (mut engine, _tmp, _worktree, _, standalone) =
            engine_with_a_watched_agent_and_terminals();
        let row = engine
            .terminal_row_id(&standalone)
            .expect("a standalone terminal is a row")
            .to_string();
        let (second, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("a second tab");
        lost_while_looked_at(
            &engine,
            "e3",
            None,
            "192.168.1.7",
            Target {
                kind: TargetKind::Terminal,
                id: standalone.clone(),
                agent: None,
            },
        );

        let refused = close_terminal(&mut engine, &second, None).expect_err("refused");
        assert!(refused.contains("192.168.1.7"), "{refused}");
        let refused = engine
            .apply(crate::engine::Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: false,
            })
            .map(|_| ())
            .expect_err("refused")
            .to_string();
        assert!(refused.contains("192.168.1.7"), "{refused}");
        assert!(engine.companion_terminals.contains_key(&standalone));
        assert!(engine.companion_terminals.contains_key(&second));

        engine.dispatch_policy = Some(crate::attachments::Policy {
            requester: None,
            force: true,
            accepted: None,
            asker: crate::attachments::Asker::Nobody,
        });
        engine
            .apply(crate::engine::Command::DeleteTerminalRow {
                row_id: row.clone(),
                force: false,
            })
            .expect("forced");
        engine.dispatch_policy = None;
        assert!(!engine.companion_terminals.contains_key(&standalone));
        assert!(!engine.companion_terminals.contains_key(&second));
        assert!(engine.terminal_row_is_closing(&row));
    }

    /// Closing or stopping one of an agent's tabs is judged against the whole
    /// row: a browser that was looking only at another tab of the agent, or
    /// only at one of its terminals, is in the way and named; the asker is
    /// exempt and forcing goes ahead. Only the tab itself is reserved, so the
    /// agent's other tab still takes new attaches meanwhile.
    #[test]
    fn closing_or_stopping_an_agents_tab_is_judged_against_the_whole_row() {
        let (mut engine, _tmp, _worktree, companion, _) =
            engine_with_a_watched_agent_and_terminals();
        engine.agent_tabs.insert(
            TabId::new("s1-tab2"),
            crate::engine::test_support::sample_tab("s1-tab2", "s1", "claude", 1),
        );
        // Nobody but e2, on the agent's terminal, and e1, on the first tab.
        lost_while_looked_at(
            &engine,
            "e2",
            None,
            "192.168.1.9",
            Target {
                kind: TargetKind::Terminal,
                id: companion.clone(),
                agent: Some("s1".to_string()),
            },
        );
        for command in [
            WireCommand::CloseAgentTab {
                session_id: "s1".to_string(),
                tab_id: "s1-tab2".to_string(),
                force: false,
            },
            WireCommand::StopAgentTab {
                session_id: "s1".to_string(),
                tab_id: "s1-tab2".to_string(),
            },
        ] {
            engine.dispatch_policy = None;
            let refused = engine.guard_wire(&command).expect_err("refused");
            let named: Vec<&str> = refused
                .blockers
                .iter()
                .filter_map(|blocker| blocker.address.as_deref())
                .collect();
            assert!(named.contains(&"192.168.1.5"), "the other tab: {refused}");
            assert!(named.contains(&"192.168.1.9"), "the terminal: {refused}");

            engine.dispatch_policy = Some(crate::attachments::Policy {
                requester: None,
                force: true,
                accepted: None,
                asker: crate::attachments::Asker::Nobody,
            });
            let held = engine.guard_wire(&command).expect("forced");
            let tab = Target {
                kind: TargetKind::Tab,
                id: "s1-slot".to_string(),
                agent: Some("s1".to_string()),
            };
            let closing = Target {
                kind: TargetKind::Tab,
                id: "s1-tab2".to_string(),
                agent: Some("s1".to_string()),
            };
            assert!(engine.attachments.attach("e9", tab, None, None).is_ok());
            assert!(
                engine
                    .attachments
                    .attach("e9", closing, None, None)
                    .is_err()
            );
            drop(held);
            engine.dispatch_policy = None;
        }

        // The asker is exempt from its own attachments, never from others'.
        let mut engine = engine;
        engine.dispatch_policy = Some(crate::attachments::Policy {
            requester: Some("e1".to_string()),
            force: false,
            accepted: None,
            asker: crate::attachments::Asker::Nobody,
        });
        let refused = engine
            .guard_wire(&WireCommand::StopAgentTab {
                session_id: "s1".to_string(),
                tab_id: "s1-tab2".to_string(),
            })
            .expect_err("e2 is still in the way");
        assert!(
            refused
                .blockers
                .iter()
                .all(|b| b.address.as_deref() != Some("192.168.1.5")),
            "{refused}"
        );
    }

    /// A standalone terminal is a row of its own, so somebody in the way of
    /// a change to an agent does not stand in the way of closing it.
    #[test]
    fn closing_a_standalone_terminal_is_judged_by_itself() {
        let (mut engine, _tmp, _worktree, _, standalone) =
            engine_with_a_watched_agent_and_terminals();
        close_terminal(&mut engine, &standalone, None).expect("nobody has it open");
        assert!(!engine.companion_terminals.contains_key(&standalone));
    }

    /// The close reserves only the terminal: while it is closing, the agent's
    /// own tab still takes new attaches, so a browser opening the agent then is
    /// not turned away as if the agent were going.
    #[test]
    fn closing_an_agents_terminal_leaves_the_agent_open_to_attach() {
        let (engine, _tmp, _worktree, companion, _) = engine_with_a_watched_agent_and_terminals();
        let refused = engine
            .reserve_destruction_judging(
                &engine.pty_row_scope(&companion),
                crate::engine::Engine::pty_scope(&companion),
            )
            .expect_err("the watcher is in the way");
        assert_eq!(refused.blockers.len(), 1, "{refused}");
        engine.attachments.register(
            "e2",
            ConnectionFacts {
                surface: Surface::Browser,
                device: None,
                address: None,
                verified: true,
                events: true,
                browser: None,
            },
            None,
        );
        let forced = crate::attachments::Policy {
            requester: Some("e2".to_string()),
            force: true,
            accepted: None,
            asker: crate::attachments::Asker::Nobody,
        };
        let reservation = engine
            .attachments
            .reserve_judging(
                &engine.pty_row_scope(&companion),
                crate::engine::Engine::pty_scope(&companion),
                &forced,
                crate::attachments::Life::Released,
                std::time::Instant::now(),
            )
            .expect("forced");
        let tab = Target {
            kind: TargetKind::Tab,
            id: "s1-tab2".to_string(),
            agent: Some("s1".to_string()),
        };
        let terminal = Target {
            kind: TargetKind::Terminal,
            id: companion.clone(),
            agent: Some("s1".to_string()),
        };
        assert!(engine.attachments.attach("e2", tab, None, None).is_ok());
        assert!(
            engine
                .attachments
                .attach("e2", terminal, None, None)
                .is_err()
        );
        engine.attachments.release(reservation);
    }
}
