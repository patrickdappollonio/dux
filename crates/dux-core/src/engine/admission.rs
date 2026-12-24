//! One change per thing at a time.
//!
//! A change a client can ask for is admitted before it starts: the engine works
//! out which admission keys ([`InFlightKey`]) the change wants, and the
//! operation registry refuses it, naming the record's id, when an open record
//! holds one of them in a conflicting mode. A change followed as an operation
//! holds what it changes until its record finishes; a change nobody follows is
//! checked the same way and holds nothing past its own call.
//!
//! An agent create holds its project shared, so two creates in one project
//! never refuse each other while a project removal is refused by either; once
//! the create has made its agent it holds that too
//! ([`Engine::record_created_session`]).
//!
//! The terminal UI's gestures keep no record, so they hold nothing, but they
//! are checked against what followed changes hold: commands through
//! [`Engine::check_command`], gestures that call an engine method directly
//! through [`Engine::check_admission`].

use super::{Engine, InFlightKey};
use crate::config::{Config, ProjectConfig};
use crate::ids::TabId;
use crate::model::TerminalOwner;
use crate::operations::{Hold, InTheWay};
use crate::wire::WireCommand;

/// What a change wants admitted, and what it holds once admitted.
#[derive(Debug)]
pub struct Admission {
    pub(crate) wants: Vec<Hold>,
    pub(crate) takes: Vec<Hold>,
}

impl TerminalOwner {
    /// The shared holds a change to this owner wants at admission: an agent's
    /// terminal shares the agent and the project it belongs to, a project's
    /// terminal shares the project, and a standalone terminal holds nothing.
    fn admission_wants(&self, sessions: &[crate::model::AgentSession]) -> Vec<Hold> {
        match self {
            Self::Session(session_id) => {
                let mut wants = vec![Hold::shared(InFlightKey::Agent(session_id.clone()))];
                wants.extend(
                    sessions
                        .iter()
                        .find(|session| session.id == *session_id)
                        .and_then(crate::model::AgentSession::project_id)
                        .map(|project| Hold::shared(InFlightKey::Project(project.to_string()))),
                );
                wants
            }
            Self::Project(project_id) => {
                vec![Hold::shared(InFlightKey::Project(project_id.clone()))]
            }
            Self::Standalone => Vec::new(),
        }
    }
}

impl Engine {
    /// Admit `command` against the open records, its keys held by the record
    /// being dispatched; a command outside admission is always admitted.
    pub(crate) fn admit_wire(&self, command: &WireCommand) -> Result<(), InTheWay> {
        match self.wire_admission(command) {
            Some(admission) => self.admit(self.operation_in_dispatch.as_deref(), &admission),
            None => Ok(()),
        }
    }

    /// The refusal `command` would meet at admission now, holding nothing, for a
    /// caller that makes slow checks first: the in-the-way refusal comes first,
    /// as it would from the engine.
    pub fn wire_admission_refusal(&self, command: &WireCommand) -> Option<InTheWay> {
        let admission = self.wire_admission(command)?;
        self.check_admission(&admission).err()
    }

    /// Check `admission` without holding anything.
    ///
    /// # Errors
    ///
    /// Returns the [`InTheWay`] naming the open record, other than the one
    /// being dispatched, that holds something `admission` wants.
    pub fn check_admission(&self, admission: &Admission) -> Result<(), InTheWay> {
        self.operations
            .admit(self.operation_in_dispatch.as_deref(), &admission.wants, &[])
    }

    /// [`Self::check_admission`] for the engine commands a surface sends itself.
    pub(crate) fn check_command(&self, command: &super::Command) -> Result<(), InTheWay> {
        use super::Command;
        use super::command::ConfigSetChange;
        let admission = match command {
            Command::BeginDeleteSession { session_id, .. } => self.agent_admission(session_id),
            Command::RemoveProject { project_id, .. }
            | Command::DeleteProject { project_id, .. } => self.project_admission(project_id),
            Command::DeleteTerminal { terminal_id, .. } => self.terminal_admission(terminal_id),
            Command::DeleteTerminalRow { row_id, .. } => self.terminal_row_admission(row_id),
            Command::UpdateMacros { .. }
            | Command::ChangeConfigSet(
                ConfigSetChange::ReplaceMacros { .. }
                | ConfigSetChange::SetMacro { .. }
                | ConfigSetChange::RemoveMacro { .. },
            ) => Self::whole(InFlightKey::MacroList),
            Command::PersistGlobalEnv { .. }
            | Command::ChangeConfigSet(
                ConfigSetChange::ReplaceEnv { .. }
                | ConfigSetChange::SetEnvVar { .. }
                | ConfigSetChange::RemoveEnvVar { .. },
            ) => Self::whole(InFlightKey::GlobalEnv),
            Command::PersistProject { action, .. } => match action.as_ref() {
                crate::worker::ProjectPersistenceAction::Add { .. } => return Ok(()),
                action => Self::whole(InFlightKey::ProjectEntry(
                    super::late_config_save::action_project_id(action).to_string(),
                )),
            },
            _ => return Ok(()),
        };
        self.check_admission(&admission)
    }

    /// A change to a whole agent (delete, stop, start).
    pub fn agent_admission(&self, session_id: &str) -> Admission {
        Admission {
            wants: self.agent_wants(session_id),
            takes: vec![Hold::exclusive(InFlightKey::Agent(session_id.to_string()))],
        }
    }

    /// A project removal or deletion.
    pub(crate) fn project_admission(&self, project_id: &str) -> Admission {
        Admission {
            wants: self.project_wants(project_id),
            takes: vec![Hold::exclusive(InFlightKey::Project(
                project_id.to_string(),
            ))],
        }
    }

    /// A terminal's close. One already closing is admitted with nothing: the
    /// record of the close that made it so holds its key until it is reaped.
    pub(crate) fn terminal_admission(&self, terminal_id: &str) -> Admission {
        if self.closing_state(terminal_id).is_some() {
            return Self::nothing();
        }
        Admission {
            wants: self.terminal_wants(terminal_id),
            takes: vec![Hold::exclusive(InFlightKey::Terminal(
                terminal_id.to_string(),
            ))],
        }
    }

    /// A change that ends every tab of terminal row `row_id`: each tab as
    /// [`Self::terminal_admission`] wants and holds it.
    pub(crate) fn terminal_row_admission(&self, row_id: &str) -> Admission {
        let mut admission = Admission {
            wants: Vec::new(),
            takes: Vec::new(),
        };
        for tab in self
            .terminal_rows
            .get(row_id)
            .map_or(&[][..], |row| row.tabs.as_slice())
        {
            let one = self.terminal_admission(tab);
            admission.wants.extend(one.wants);
            admission.takes.extend(one.takes);
        }
        admission
    }

    /// Admit `admission`, holding its keys on `record` when there is one.
    ///
    /// # Errors
    ///
    /// Returns the [`InTheWay`] naming the open record, other than `record`,
    /// that holds something `admission` wants.
    pub fn admit(&self, record: Option<&str>, admission: &Admission) -> Result<(), InTheWay> {
        self.operations
            .admit(record, &admission.wants, &admission.takes)
    }

    /// What `command` wants and holds, or `None` for a command outside
    /// admission.
    pub(crate) fn wire_admission(&self, command: &WireCommand) -> Option<Admission> {
        match command {
            WireCommand::DeleteSession { session_id, .. }
            | WireCommand::DetachAgent { session_id, .. }
            | WireCommand::ReconnectSession { session_id, .. } => {
                Some(self.agent_admission(session_id))
            }
            WireCommand::RemoveProject { project_id }
            | WireCommand::DeleteProject { project_id } => Some(self.project_admission(project_id)),
            WireCommand::CreateAgent { project_id, .. }
            | WireCommand::CreateAgentFromWorktree { project_id, .. }
            | WireCommand::CreateAgentFromPr { project_id, .. } => {
                let project = vec![Hold::shared(InFlightKey::Project(project_id.clone()))];
                Some(Admission {
                    wants: project.clone(),
                    takes: project,
                })
            }
            WireCommand::ForkSession { session_id, .. } => {
                let mut holds = vec![Hold::shared(InFlightKey::Agent(session_id.clone()))];
                holds.extend(
                    self.project_of(session_id)
                        .map(|project| Hold::shared(InFlightKey::Project(project.to_string()))),
                );
                Some(Admission {
                    wants: holds.clone(),
                    takes: holds,
                })
            }
            WireCommand::CloseAgentTab {
                session_id, tab_id, ..
            }
            | WireCommand::StopAgentTab { session_id, tab_id }
            | WireCommand::MakeAgentTabFirst { session_id, tab_id } => {
                Some(self.tab_admission(session_id, TabId::new(tab_id.clone())))
            }
            WireCommand::DeleteTerminal { terminal_id, .. } => {
                Some(self.terminal_admission(terminal_id))
            }
            WireCommand::DeleteTerminalRow { row_id, .. } => {
                Some(self.terminal_row_admission(row_id))
            }
            WireCommand::UpdateMacros { .. }
            | WireCommand::SetMacro { .. }
            | WireCommand::RemoveMacro { .. } => Some(Self::whole(InFlightKey::MacroList)),
            WireCommand::PersistGlobalEnv { .. }
            | WireCommand::SetGlobalEnvVar { .. }
            | WireCommand::RemoveGlobalEnvVar { .. } => Some(Self::whole(InFlightKey::GlobalEnv)),
            WireCommand::SaveProviders { .. } => Some(Self::whole(InFlightKey::ProviderList)),
            _ => None,
        }
    }

    /// A change to one tab of `session_id`: the tab, and its agent shared. A tab
    /// already closing is admitted with nothing, as a closing terminal is.
    pub fn tab_admission(&self, session_id: &str, tab_id: TabId) -> Admission {
        if self.closing_state(tab_id.as_str()).is_some() {
            return Self::nothing();
        }
        Admission {
            wants: vec![
                Hold::exclusive(InFlightKey::Tab(tab_id.clone())),
                Hold::shared(InFlightKey::Agent(session_id.to_string())),
            ],
            takes: vec![Hold::exclusive(InFlightKey::Tab(tab_id))],
        }
    }

    /// A change that opens something new inside `owner`: the owner shared,
    /// and nothing held, because what it makes does not exist yet.
    pub fn inside_admission(&self, owner: &TerminalOwner) -> Admission {
        Admission {
            wants: self.owner_wants(owner),
            takes: Vec::new(),
        }
    }

    fn nothing() -> Admission {
        Admission {
            wants: Vec::new(),
            takes: Vec::new(),
        }
    }

    pub(crate) fn whole(key: InFlightKey) -> Admission {
        let hold = vec![Hold::exclusive(key)];
        Admission {
            wants: hold.clone(),
            takes: hold,
        }
    }

    fn project_of(&self, session_id: &str) -> Option<&str> {
        self.sessions
            .iter()
            .find(|session| session.id == session_id)
            .and_then(|session| session.project_id())
    }

    fn agent_wants(&self, session_id: &str) -> Vec<Hold> {
        let mut wants = self.agent_subtree(session_id);
        wants.extend(
            self.project_of(session_id)
                .map(|project| Hold::shared(InFlightKey::Project(project.to_string()))),
        );
        wants
    }

    /// The agent, each of its tabs and each of its own terminals, exclusive.
    fn agent_subtree(&self, session_id: &str) -> Vec<Hold> {
        let mut wants = vec![Hold::exclusive(InFlightKey::Agent(session_id.to_string()))];
        wants.extend(
            self.tab_ids_for_session(session_id)
                .into_iter()
                .map(|tab| Hold::exclusive(InFlightKey::Tab(tab))),
        );
        wants.extend(self.terminals_owned_by(&TerminalOwner::Session(session_id.to_string())));
        wants
    }

    fn project_wants(&self, project_id: &str) -> Vec<Hold> {
        let mut wants = vec![
            Hold::exclusive(InFlightKey::Project(project_id.to_string())),
            Hold::exclusive(InFlightKey::ProjectEntry(project_id.to_string())),
        ];
        for session in &self.sessions {
            if session.project_id() == Some(project_id) {
                wants.extend(self.agent_subtree(&session.id));
            }
        }
        wants.extend(self.terminals_owned_by(&TerminalOwner::Project(project_id.to_string())));
        wants
    }

    fn terminal_wants(&self, terminal_id: &str) -> Vec<Hold> {
        let mut wants = vec![Hold::exclusive(InFlightKey::Terminal(
            terminal_id.to_string(),
        ))];
        if let Some(terminal) = self.companion_terminals.get(terminal_id) {
            wants.extend(self.owner_wants(&terminal.owner));
        }
        wants
    }

    fn owner_wants(&self, owner: &TerminalOwner) -> Vec<Hold> {
        owner.admission_wants(&self.sessions)
    }

    fn terminals_owned_by(&self, owner: &TerminalOwner) -> Vec<Hold> {
        self.companion_terminals
            .iter()
            .filter(|(_, terminal)| &terminal.owner == owner)
            .map(|(id, _)| Hold::exclusive(InFlightKey::Terminal(id.clone())))
            .collect()
    }
}

/// A save of `candidate` over `memory`: each thing in `config.toml` it changes,
/// wanted and held alone. Projects go by entry and the macros, global
/// environment and providers as one thing each; every other setting by its path.
pub(crate) fn config_admission(memory: &Config, candidate: &Config) -> Admission {
    let mut keys: Vec<InFlightKey> = Vec::new();
    for entry in memory.projects.iter().chain(&candidate.projects) {
        let find = |projects: &[ProjectConfig]| projects.iter().find(|p| p.id == entry.id).cloned();
        let key = InFlightKey::ProjectEntry(entry.id.clone());
        if find(&memory.projects) != find(&candidate.projects) && !keys.contains(&key) {
            keys.push(key);
        }
    }
    if memory.macros != candidate.macros {
        keys.push(InFlightKey::MacroList);
    }
    if memory.env != candidate.env {
        keys.push(InFlightKey::GlobalEnv);
    }
    if memory.providers != candidate.providers
        || memory.defaults.provider != candidate.defaults.provider
    {
        keys.push(InFlightKey::ProviderList);
    }
    let settings = |config: &Config| serde_json::to_value(settings_only(config));
    match (settings(memory), settings(candidate)) {
        (Ok(memory_settings), Ok(candidate_settings)) => {
            changed_settings(&memory_settings, &candidate_settings, "", &mut keys);
        }
        // A comparison that cannot be made must not pass for "nothing changed":
        // say why, and hold every setting a save can carry, so the save is
        // admitted only beside a change to something else.
        (memory_settings, candidate_settings) => {
            let error = memory_settings
                .err()
                .or_else(|| candidate_settings.err())
                .map_or_else(
                    || "the comparison failed".to_string(),
                    |error| error.to_string(),
                );
            crate::logger::warn(&format!(
                "could not compare the config's settings, so the save holds every one of \
                 them: {error}"
            ));
            keys.extend(
                every_setting_path(memory, candidate)
                    .into_iter()
                    .map(InFlightKey::ConfigSetting),
            );
        }
    }
    let holds: Vec<Hold> = keys.into_iter().map(Hold::exclusive).collect();
    Admission {
        wants: holds.clone(),
        takes: holds,
    }
}

/// `config` without the parts a save holds as one thing of their own: the
/// project list, the macros, the global environment, the providers and the
/// default provider.
fn settings_only(config: &Config) -> Config {
    let mut rest = config.clone();
    rest.projects = Vec::new();
    rest.macros = crate::config::MacrosConfig::default();
    rest.env = std::collections::BTreeMap::new();
    rest.providers = crate::config::ProvidersConfig::default();
    rest.defaults.provider = String::new();
    rest
}

/// The key of every setting that `a` or `b` can change, for a comparison that
/// cannot be made: every path a config's structure produces, and every entry of
/// the one table whose keys are the user's.
fn every_setting_path(a: &Config, b: &Config) -> Vec<String> {
    let mut paths = Vec::new();
    if let Ok(value) = serde_json::to_value(settings_only(&Config::default())) {
        collect_setting_paths(&value, "", &mut paths);
    }
    for name in a.keys.bindings.keys().chain(b.keys.bindings.keys()) {
        let path = format!("keys.bindings.{name}");
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Push `path` and the path of everything under it in `value`.
fn collect_setting_paths(value: &serde_json::Value, path: &str, paths: &mut Vec<String>) {
    if !path.is_empty() {
        paths.push(path.to_string());
    }
    let Some(object) = value.as_object() else {
        return;
    };
    for (name, inner) in object {
        let inner_path = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        collect_setting_paths(inner, &inner_path, paths);
    }
}

/// Push the dotted path of each value that differs between `a` and `b`.
fn changed_settings(
    a: &serde_json::Value,
    b: &serde_json::Value,
    path: &str,
    keys: &mut Vec<InFlightKey>,
) {
    use serde_json::Value;
    if a == b {
        return;
    }
    let (Value::Object(a), Value::Object(b)) = (a, b) else {
        keys.push(InFlightKey::ConfigSetting(path.to_string()));
        return;
    };
    for name in a
        .keys()
        .chain(b.keys().filter(|name| !a.contains_key(*name)))
    {
        let inner = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}.{name}")
        };
        changed_settings(
            a.get(name).unwrap_or(&Value::Null),
            b.get(name).unwrap_or(&Value::Null),
            &inner,
            keys,
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::Command;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::operations::{Hold, OperationKind};

    use super::*;

    /// A terminal UI gesture keeps no record, so it holds nothing, but it is
    /// still refused, with the sentence naming the operation, while a change
    /// another surface follows holds what the gesture would change. One that
    /// would end a terminal somebody else is in the way of is refused too,
    /// naming who and from where; the terminal UI's own attachments are never
    /// in its way.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one engine, each step asserting on the state the previous step left"
    )]
    fn a_terminal_ui_command_is_refused_while_a_followed_operation_holds_what_it_changes() {
        use crate::attachments::{ConnectionFacts, Heard, Surface, Target, TargetKind};

        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        for id in ["s1", "s2", "s3"] {
            let session = sample_session(id, "p1", id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        engine.open_operation("op-held", OperationKind::AgentStop);
        engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[
                    Hold::exclusive(InFlightKey::Agent("s1".to_string())),
                    Hold::exclusive(InFlightKey::MacroList),
                    Hold::exclusive(InFlightKey::GlobalEnv),
                ],
            )
            .unwrap();
        // A browser that drove s2 lost its connection while looking at it;
        // the terminal UI draws s3.
        let tab = |agent: &str| Target {
            kind: TargetKind::Tab,
            id: format!("{agent}-slot"),
            agent: Some(agent.to_string()),
        };
        engine.attachments.register(
            "e1",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some(
                    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                     (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36"
                        .to_string(),
                ),
                address: Some("192.168.1.5".parse().unwrap()),
                verified: true,
                events: true,
                browser: None,
            },
            Some(Heard::now()),
        );
        engine.attachments.lose_a_driver(
            "e1",
            tab("s2"),
            std::time::Instant::now(),
            std::time::Duration::from_secs(300),
        );
        engine.attachments.register(
            crate::attachments::TERMINAL_UI_CONNECTION,
            ConnectionFacts {
                surface: Surface::TerminalUi,
                device: Some(crate::background_serve::TUI_DEVICE_LABEL.to_string()),
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        engine.attachments.set_terminal_ui(vec![tab("s3")], None);

        let held: &[&str] = &["op-held", "stopping an agent"];
        let delete = |id: &str| Command::BeginDeleteSession {
            branches: None,
            session_id: id.to_string(),
            delete_worktree: false,
            delete_branch: None,
            delete_folder: None,
        };
        // (what, command, the sentence it is refused with, or `None` to go ahead)
        let commands: Vec<(&str, Command, Option<&[&str]>)> = vec![
            ("an agent delete", delete("s1"), Some(held)),
            (
                "a project removal",
                Command::RemoveProject {
                    project_id: "p1".to_string(),
                    project_name: "p1".to_string(),
                },
                Some(held),
            ),
            (
                "a project deletion",
                Command::DeleteProject {
                    project_id: "p1".to_string(),
                    project_name: "p1".to_string(),
                },
                Some(held),
            ),
            (
                "a macro save",
                Command::UpdateMacros {
                    macros: crate::config::MacrosConfig::default(),
                },
                Some(held),
            ),
            (
                "an environment save",
                Command::PersistGlobalEnv {
                    env: std::collections::BTreeMap::default(),
                },
                Some(held),
            ),
            (
                "a delete of an agent a browser was looking at",
                delete("s2"),
                Some(&["Chrome on macOS", "192.168.1.5"]),
            ),
            (
                "a delete of an agent only the terminal UI draws",
                delete("s3"),
                None,
            ),
        ];
        for (name, command, refused_with) in commands {
            match (engine.apply(command), refused_with) {
                (Err(refused), Some(needles)) => {
                    let sentence = refused.to_string();
                    for needle in needles {
                        assert!(sentence.contains(needle), "{name}: {sentence}");
                    }
                }
                (Ok(_), None) => {}
                (Err(refused), None) => panic!("{name} was refused: {refused}"),
                (Ok(_), Some(_)) => panic!("{name} went ahead"),
            }
        }
        // The web's own kill of an agent's processes is refused the same way.
        let Err(refused) = engine.apply_wire(WireCommand::KillSessionPty {
            session_id: "s2".to_string(),
        }) else {
            panic!("a kill of an agent a browser was looking at went ahead");
        };
        assert!(refused.to_string().contains("192.168.1.5"), "{refused}");
        // So is a stop of one tab: of an agent a change holds, naming that
        // change, and of a tab a browser was looking at, naming who.
        let stop_tab = |agent: &str| WireCommand::StopAgentTab {
            session_id: agent.to_string(),
            tab_id: format!("{agent}-slot"),
        };
        for (agent, needle) in [("s1", "op-held"), ("s2", "192.168.1.5")] {
            let Err(refused) = engine.apply_wire(stop_tab(agent)) else {
                panic!("a stop of {agent}'s tab went ahead");
            };
            assert!(refused.to_string().contains(needle), "{refused}");
        }
        assert!(engine.sessions.iter().any(|s| s.id == "s1"));
        assert!(engine.sessions.iter().any(|s| s.id == "s2"));
        assert!(engine.projects.iter().any(|p| p.id == "p1"));
    }

    /// A change to a terminal holds what its owner holds: an agent's own
    /// terminal shares the agent and the project it belongs to, a project's
    /// terminal shares the project, and a standalone terminal holds nothing.
    #[test]
    fn a_terminal_owner_holds_its_own_kind_at_admission() {
        let sessions = vec![crate::engine::test_support::sample_session(
            "s1", "p1", "feature",
        )];
        let agent = TerminalOwner::Session("s1".to_string());
        assert_eq!(
            agent.admission_wants(&sessions),
            vec![
                Hold::shared(InFlightKey::Agent("s1".to_string())),
                Hold::shared(InFlightKey::Project("p1".to_string())),
            ]
        );
        let project = TerminalOwner::Project("p1".to_string());
        assert_eq!(
            project.admission_wants(&sessions),
            vec![Hold::shared(InFlightKey::Project("p1".to_string()))]
        );
        assert!(
            TerminalOwner::Standalone
                .admission_wants(&sessions)
                .is_empty(),
            "a standalone terminal belongs to nothing a change can hold"
        );
    }
}
