//! Following a `config.toml` save the writer had not finished when its caller
//! stopped waiting: a keyed busy and an operation record now, its outcome when
//! the write ends, and then a reload, so dux runs with what the file holds. The
//! record holds what the save changes, so a second change to the same thing is
//! refused until the write ends. Until then memory keeps what it had, so no
//! other save writes the change, and a failed change is undone.

use std::collections::HashMap;

use crate::config::ProjectConfig;
use crate::config_queue::{EagerSaveError, PendingConfigSave};
use crate::engine::{Engine, EventReaction, Final, HandlerStatusOp, ResolvedFinal, StatusUpdate};
use crate::model::ProviderKind;
use crate::operations::{Hold, InTheWay, OperationKind, OperationState};
use crate::status_text::StatusText;
use crate::statusline::StatusTone;
use crate::worker::{ProjectPersistenceAction, WorkerEvent};

/// What the engine does when a followed save ends, before the reload.
#[derive(Debug)]
pub enum LateSaveFollowUp {
    /// Nothing more: memory never took the change, and the reload brings it in.
    Reload,
    /// A provider save, whose stored provider references follow it once it is written.
    Providers(Box<super::providers_save::LateProviderSave>),
    /// Putting the provider settings back after a provider save's database commit failed.
    PutBackProviders {
        /// Why committing the stored provider references failed.
        error: String,
        /// What came back without comments, when providers were removed.
        removed_note: &'static str,
    },
    /// A change to the project list, which the session database already holds.
    Project(Box<LateProjectChange>),
}

/// A project change whose `config.toml` write is followed. Memory's
/// `config.projects` keeps the project as it was until the write ends.
#[derive(Debug)]
pub enum LateProjectChange {
    /// A project added to the database and the workspace.
    Added {
        /// The project added.
        project_id: String,
    },
    /// A project removed from the database and the workspace.
    Removed {
        /// The project removed.
        project_id: String,
    },
    /// One project setting changed in the database and the workspace.
    Setting {
        /// The change.
        action: Box<ProjectPersistenceAction>,
    },
}

/// Which project change a save of the project list carries.
#[derive(Clone, Copy, Debug)]
pub enum ProjectChange<'a> {
    /// The project with this id was added.
    Added(&'a str),
    /// The project with this id was removed.
    Removed(&'a str),
    /// This setting changed.
    Setting(&'a ProjectPersistenceAction),
}

impl<'a> ProjectChange<'a> {
    /// The change `action` makes to the project list.
    pub fn of(action: &'a ProjectPersistenceAction) -> Self {
        match action {
            ProjectPersistenceAction::Add { project, .. } => Self::Added(&project.id),
            ProjectPersistenceAction::Remove { project_id, .. }
            | ProjectPersistenceAction::Delete { project_id, .. } => Self::Removed(project_id),
            ProjectPersistenceAction::UpdateDefaultProvider { .. }
            | ProjectPersistenceAction::UpdateAutoReopen { .. }
            | ProjectPersistenceAction::UpdateStartupCommand { .. }
            | ProjectPersistenceAction::ChangeEnv { .. } => Self::Setting(action),
        }
    }

    fn late(self) -> LateProjectChange {
        match self {
            Self::Added(id) => LateProjectChange::Added {
                project_id: id.to_string(),
            },
            Self::Removed(id) => LateProjectChange::Removed {
                project_id: id.to_string(),
            },
            Self::Setting(action) => LateProjectChange::Setting {
                action: Box::new(action.clone()),
            },
        }
    }
}

/// The project `action` changes.
pub(crate) fn action_project_id(action: &ProjectPersistenceAction) -> &str {
    match action {
        ProjectPersistenceAction::Add { project, .. } => &project.id,
        ProjectPersistenceAction::Remove { project_id, .. }
        | ProjectPersistenceAction::Delete { project_id, .. }
        | ProjectPersistenceAction::UpdateDefaultProvider { project_id, .. }
        | ProjectPersistenceAction::UpdateAutoReopen { project_id, .. }
        | ProjectPersistenceAction::UpdateStartupCommand { project_id, .. }
        | ProjectPersistenceAction::ChangeEnv { project_id, .. } => project_id,
    }
}

/// The change that puts `action`'s field back to `before`'s value.
fn reverting(
    action: &ProjectPersistenceAction,
    before: &ProjectConfig,
) -> Option<ProjectPersistenceAction> {
    let project_id = before.id.clone();
    let project_name = before.name.clone().unwrap_or_default();
    Some(match action {
        ProjectPersistenceAction::UpdateDefaultProvider { global_default, .. } => {
            ProjectPersistenceAction::UpdateDefaultProvider {
                project_id,
                project_name,
                provider: before.default_provider.as_deref().map(ProviderKind::new),
                global_default: global_default.clone(),
            }
        }
        ProjectPersistenceAction::UpdateAutoReopen { .. } => {
            ProjectPersistenceAction::UpdateAutoReopen {
                project_id,
                project_name,
                auto_reopen_agents: before.auto_reopen_agents,
            }
        }
        ProjectPersistenceAction::UpdateStartupCommand { .. } => {
            ProjectPersistenceAction::UpdateStartupCommand {
                project_id,
                project_name,
                startup_command: before.startup_command.clone(),
            }
        }
        // Only the variables the change named go back, each to its earlier value
        // or its absence, so a variable another save set meanwhile stays.
        ProjectPersistenceAction::ChangeEnv { changes, .. } => {
            ProjectPersistenceAction::ChangeEnv {
                project_id,
                project_name,
                changes: changes
                    .keys()
                    .map(|name| (name.clone(), before.env.get(name).cloned()))
                    .collect(),
            }
        }
        ProjectPersistenceAction::Add { .. }
        | ProjectPersistenceAction::Remove { .. }
        | ProjectPersistenceAction::Delete { .. } => return None,
    })
}

impl LateProjectChange {
    fn project_id(&self) -> &str {
        match self {
            Self::Added { project_id } | Self::Removed { project_id } => project_id,
            Self::Setting { action } => action_project_id(action),
        }
    }
}

/// `projects` with `id`'s entry as `saved` has it, in its place there, or without one.
fn keep_as_saved(projects: &mut Vec<ProjectConfig>, id: &str, saved: &[ProjectConfig]) {
    let saved = saved
        .iter()
        .position(|entry| entry.id == id)
        .map(|at| (at, saved[at].clone()));
    match (projects.iter().position(|entry| entry.id == id), saved) {
        (Some(at), Some((_, entry))) => projects[at] = entry,
        (Some(at), None) => {
            projects.remove(at);
        }
        (None, Some((at, entry))) => projects.insert(at.min(projects.len()), entry),
        (None, None) => {}
    }
}

/// A followed save's status op, what it saves, and what follows its end.
#[derive(Debug)]
pub struct LateConfigSave {
    op: HandlerStatusOp<()>,
    subject: StatusText,
    follow_up: LateSaveFollowUp,
    /// The config the save writes.
    writes: Box<crate::config::Config>,
    limit_seconds: u64,
    /// Its limit ran out with the write still running; its final has been shown.
    stalled: bool,
}

/// The config saves still being written after their callers stopped waiting.
#[derive(Debug, Default)]
pub struct LateConfigSaves {
    saves: HashMap<String, LateConfigSave>,
    /// The record of a save followed since the wire command now running began.
    left_writing: Option<String>,
    /// Projects with a change on its way to the session database, and how many.
    projects_saving: HashMap<String, usize>,
    /// What the next provider save runs in place of its commit, which then fails.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) provider_commit_fault: Option<super::providers_save::CommitFault>,
}

impl LateConfigSaves {
    /// A change to `project` is on its way to the session database.
    pub(crate) fn project_save_started(&mut self, project: &str) {
        *self.projects_saving.entry(project.to_string()).or_default() += 1;
    }

    /// The session database answered a change to `project`.
    pub(crate) fn project_save_answered(&mut self, project: &str) {
        if let Some(count) = self.projects_saving.get_mut(project) {
            *count -= 1;
            if *count == 0 {
                self.projects_saving.remove(project);
            }
        }
    }

    /// Whether a change to `project` is on its way to the session database.
    pub(crate) fn project_saving(&self, project: &str) -> bool {
        self.projects_saving.contains_key(project)
    }

    /// Forget whether a save was followed, before a wire command runs.
    pub(crate) fn begin_command(&mut self) {
        self.left_writing = None;
    }

    /// The busy key of a save the wire command that just ran left still being written.
    pub(crate) fn command_left_writing(&self) -> Option<String> {
        self.left_writing.clone()
    }
}

/// What came of asking for the reload that follows dux's own write to `config.toml`.
#[derive(Debug)]
pub(super) enum OwnReload {
    /// The reload is running.
    Started,
    /// Another reload was running, so this one runs right after it.
    AfterTheRunningOne,
    /// Other followed writes to the file still run; the last to end reloads.
    AfterOtherWrites,
    /// The reload could not start, for this reason, as a clause.
    NotStarted(String),
}

/// The key the records of a stalled save wait on, for its outcome after its final.
fn stalled_key(key: &str) -> String {
    format!("{key}:after-stall")
}

/// The sentence for a save that is still being written, `subject` naming what it saves.
pub fn still_writing_sentence(subject: &StatusText) -> StatusText {
    crate::status_text![
        "dux is still writing ",
        subject,
        " to config.toml, because the disk is slow or another program or an earlier write \
         holds the file; it says here when the write ends."
    ]
}

impl Engine {
    /// Follow a save of `writes` the writer has not finished: register its keyed
    /// busy and a record under the same key holding `holds`, wait on a worker
    /// thread, and return the busy to show. Its end arrives as `ConfigSaveEnded`.
    pub fn follow_config_save(
        &mut self,
        pending: PendingConfigSave,
        subject: impl Into<StatusText>,
        follow_up: LateSaveFollowUp,
        writes: crate::config::Config,
        holds: &[Hold],
    ) -> StatusUpdate {
        let subject = subject.into();
        let limit_seconds = pending.limit().as_secs();
        let op = crate::engine::status_op(still_writing_sentence(&subject))
            .resolve_in_handler(|(): &()| Final::clear())
            .with_scope(self.current_origin.clone());
        let key = op.id().to_string();
        let busy = self.begin_status_op(&op);
        self.open_operation(&key, OperationKind::ConfigWrite);
        let _ = self.operations.admit(Some(&key), &[], holds);
        self.late_config_saves.left_writing = Some(key.clone());
        let tx = self.worker_tx.clone();
        let waiting_key = key.clone();
        let spawned =
            super::spawn_worker::spawn_engine_thread("dux-config-save-follow", move || {
                let result = match pending.wait_within_limit() {
                    Ok(result) => result,
                    Err(stalled) => {
                        let _ = tx.send(WorkerEvent::ConfigSaveStalled {
                            key: waiting_key.clone(),
                        });
                        stalled.wait()
                    }
                };
                let _ = tx.send(WorkerEvent::ConfigSaveEnded {
                    key: waiting_key,
                    result,
                });
            });
        if let Err(error) = spawned {
            // The key is retired below, so nothing may adopt it as a running save.
            self.late_config_saves.left_writing = None;
            self.retire_status_key(&key);
            let sentence = crate::status_text![
                "dux cannot tell whether ",
                &subject,
                format!(
                    " will be written to config.toml: the write had not ended in time, and dux \
                     could not start the worker that waits for it ({error}). Reload the config \
                     in a few seconds to see what the file holds."
                )
            ];
            self.operations.finish_awaiting_as(
                &key,
                OperationState::Unknown,
                sentence.message(),
                sentence.segments(),
                std::time::Instant::now(),
            );
            return StatusUpdate::warning(sentence).with_key(key);
        }
        self.late_config_saves.saves.insert(
            key,
            LateConfigSave {
                op,
                subject,
                follow_up,
                writes: Box::new(writes),
                limit_seconds,
                stalled: false,
            },
        );
        busy
    }

    /// The refusal for a change, made by `change`, when made to what a save still
    /// being written writes it changes something that save holds. For a change
    /// that may equal what memory has, which a save of it alone would not refuse.
    pub fn change_in_the_way(
        &self,
        change: impl Fn(&mut crate::config::Config),
    ) -> Option<InTheWay> {
        self.late_config_saves.saves.values().find_map(|save| {
            let mut changed = (*save.writes).clone();
            change(&mut changed);
            let admission = super::admission::config_admission(&save.writes, &changed);
            self.check_admission(&admission).err()
        })
    }

    /// The sentence the terminal UI shows for `refusal`: an earlier write is
    /// named by what it saves, never by a record id it cannot look up.
    pub fn terminal_refusal(&self, refusal: &InTheWay) -> StatusText {
        if refusal.kind == OperationKind::ConfigWrite {
            if let Some(save) = self.late_config_saves.saves.get(&refusal.id) {
                return crate::status_text![
                    "Another change is still running here: dux is still writing ",
                    &save.subject,
                    " to config.toml, so dux did not make this one. Try again once the status \
                     line says that write has ended."
                ];
            }
            return crate::status_text![
                "Another change is still running here: an earlier change to the same thing is \
                 still being written to config.toml, so dux did not make this one. Try again once \
                 the status line says that write has ended."
            ];
        }
        StatusText::plain(refusal.to_string())
    }

    /// Keep each project whose change is still being written in `projects` as
    /// memory's `config.projects` has it; called before memory takes `projects`.
    pub fn keep_late_project_changes_out(&self, projects: &mut Vec<ProjectConfig>) {
        for save in self.late_config_saves.saves.values() {
            if let LateSaveFollowUp::Project(change) = &save.follow_up {
                keep_as_saved(projects, change.project_id(), &self.config.projects);
            }
        }
    }

    /// A followed save's limit ran out with the write still running: say so as its
    /// final, and leave the records that follow it waiting for the real outcome.
    pub(crate) fn stall_late_config_save(&mut self, key: &str) -> EventReaction {
        let Some(save) = self.late_config_saves.saves.get_mut(key) else {
            return EventReaction::Nothing;
        };
        save.stalled = true;
        let sentence = crate::status_text![
            format!(
                "dux has waited {} seconds for config.toml to take ",
                save.limit_seconds
            ),
            &save.subject,
            ", and the write has still not ended, so dux cannot tell yet whether the change \
             will be saved. It says here when the write ends; until then, reload the config \
             to see what the file holds."
        ];
        let scope = save.op.scope().clone();
        self.operations.hand_off(key, &stalled_key(key));
        ResolvedFinal::new(key, Final::warning(sentence))
            .with_scope(scope)
            .into_reaction()
    }

    /// A followed save ended: its outcome, with a failed change undone, and then the
    /// reload that brings memory to the file once no followed save is still running.
    pub(crate) fn finish_late_config_save(
        &mut self,
        key: &str,
        result: &Result<(), String>,
    ) -> EventReaction {
        let Some(LateConfigSave {
            op,
            subject,
            follow_up,
            stalled,
            ..
        }) = self.late_config_saves.saves.remove(key)
        else {
            return EventReaction::Nothing;
        };
        let record_key = if stalled {
            stalled_key(key)
        } else {
            key.to_string()
        };
        let mut reactions = Vec::new();
        let ended = self.end_late_change(result, follow_up, &record_key, &mut reactions);
        let reload = self.reload_once_late_writes_end();
        let (tone, text, state) = ended.told(&subject, &reload);
        self.finish_late_records(&record_key, tone, state, &text);
        let scope = op.scope().clone();
        if stalled {
            let status = match tone {
                StatusTone::Info => StatusUpdate::info(text),
                StatusTone::Warning => StatusUpdate::warning(text),
                _ => StatusUpdate::error(text),
            };
            reactions.insert(0, EventReaction::Status(status.with_scope(scope)));
        } else {
            let outcome = match tone {
                StatusTone::Info => Final::info(text),
                StatusTone::Warning => Final::warning(text),
                _ => Final::error(text),
            };
            reactions.insert(
                0,
                ResolvedFinal::new(key, outcome)
                    .with_scope(scope)
                    .into_reaction(),
            );
        }
        EventReaction::Multi(reactions)
    }

    /// Ask for the reload that follows dux's own write to `config.toml`, unless a
    /// followed write still runs, whose end asks instead; says what came of it.
    pub(super) fn reload_once_late_writes_end(&mut self) -> OwnReload {
        if !self.late_config_saves.saves.is_empty() {
            return OwnReload::AfterOtherWrites;
        }
        let was_reloading = self.reloading;
        let asked = self.reload_after_own_config_write(|engine| {
            engine.apply(crate::engine::Command::ReloadConfig)
        });
        match asked {
            Ok(_) if was_reloading => OwnReload::AfterTheRunningOne,
            Ok(_) if self.reloading => OwnReload::Started,
            // Held until the project changes being written reach the file.
            Ok(_) if self.reload_origin.waits_for_project_writes() => OwnReload::AfterOtherWrites,
            Ok(EventReaction::Status(refused)) => {
                OwnReload::NotStarted(as_clause(&refused.message))
            }
            Ok(_) => OwnReload::NotStarted("the reload did not start".to_string()),
            Err(error) => OwnReload::NotStarted(as_clause(&format!("{error:#}"))),
        }
    }

    /// End every record waiting on `key`: by `state` where the change knows more
    /// than its tone, else by the tone and each record's own notes.
    fn finish_late_records(
        &self,
        key: &str,
        tone: StatusTone,
        state: Option<OperationState>,
        text: &StatusText,
    ) {
        let now = std::time::Instant::now();
        match state {
            Some(state) => {
                self.operations.finish_awaiting_as(
                    key,
                    state,
                    text.message(),
                    text.segments(),
                    now,
                );
            }
            None => {
                self.operations
                    .finish_by_key(key, tone, text.message(), text.segments(), now);
            }
        }
    }

    /// Adopt a change whose followed write landed, or undo one whose write failed.
    fn end_late_change(
        &mut self,
        result: &Result<(), String>,
        follow_up: LateSaveFollowUp,
        record_key: &str,
        reactions: &mut Vec<EventReaction>,
    ) -> LateEnd {
        match (result, follow_up) {
            (Ok(()), LateSaveFollowUp::Providers(save)) => {
                match self.adopt_late_provider_save(*save) {
                    Ok(()) => LateEnd::Saved { in_use: true },
                    Err(error) => LateEnd::ProvidersNotAdopted(error),
                }
            }
            (
                Ok(()),
                LateSaveFollowUp::PutBackProviders {
                    error,
                    removed_note,
                },
            ) => LateEnd::PutBack(format!(
                "Could not save provider settings because committing stored provider \
                 references failed ({error}). The provider settings in config.toml were put \
                 back{removed_note}. Check disk space and permissions, then try again."
            )),
            (Ok(()), LateSaveFollowUp::Project(_)) => LateEnd::Saved { in_use: true },
            (Ok(()), LateSaveFollowUp::Reload) => LateEnd::Saved { in_use: false },
            (Err(error), follow_up) => {
                self.undo_late_change(follow_up, error.clone(), record_key, reactions)
            }
        }
    }

    /// Undo a change whose followed write failed, so nothing writes it later, and
    /// set its records' notes to what is still created or removed.
    fn undo_late_change(
        &mut self,
        follow_up: LateSaveFollowUp,
        error: String,
        record_key: &str,
        reactions: &mut Vec<EventReaction>,
    ) -> LateEnd {
        let (after, state) = match follow_up {
            LateSaveFollowUp::Reload | LateSaveFollowUp::Providers(_) => (
                "Nothing changed; make the change again once the file can be written.".into(),
                None,
            ),
            LateSaveFollowUp::PutBackProviders {
                error: commit_error,
                ..
            } => {
                return LateEnd::PutBackFailed {
                    commit_error,
                    restore_error: error,
                };
            }
            LateSaveFollowUp::Project(change) => match *change {
                LateProjectChange::Added { project_id } => {
                    reactions.push(EventReaction::RebuildLeftItems);
                    (self.undo_late_project_add(&project_id, record_key), None)
                }
                LateProjectChange::Removed { .. } => {
                    return LateEnd::ProjectBack { error };
                }
                LateProjectChange::Setting { action } => {
                    reactions.push(EventReaction::RebuildLeftItems);
                    self.undo_late_project_setting(&action)
                }
            },
        };
        LateEnd::NotWritten {
            error,
            after,
            state,
        }
    }

    fn undo_late_project_add(&mut self, project_id: &str, record_key: &str) -> StatusText {
        if self
            .sessions
            .iter()
            .any(|session| session.project_id() == Some(project_id))
        {
            return "Agents were created in the project meanwhile, so dux kept it; it is written \
                    to config.toml the next time dux saves its projects."
                .into();
        }
        let removed = self.session_store.delete_project(project_id);
        self.remove_project_from_runtime(project_id);
        match removed {
            Ok(()) => {
                self.operations.retract_created(record_key, project_id);
                "dux took the project back out, so nothing changed; add it again once the file \
                 can be written."
                    .into()
            }
            Err(database_error) => StatusText::plain(format!(
                "dux took the project out of the list, but removing it from the session \
                 database failed too ({database_error:#}), so it can come back and be written \
                 to config.toml when dux next reads its projects."
            )),
        }
    }

    /// Put the setting back as memory's `config.projects` still has it: no other
    /// change to the project was let through while this one was being written.
    /// Where the database keeps the change, the change is partly applied.
    fn undo_late_project_setting(
        &mut self,
        action: &ProjectPersistenceAction,
    ) -> (StatusText, Option<OperationState>) {
        let project_id = action_project_id(action);
        let revert = self
            .config
            .projects
            .iter()
            .find(|entry| entry.id == project_id)
            .and_then(|before| reverting(action, before));
        let Some(revert) = revert else {
            return (
                "dux could not tell what the setting was before, so the session database keeps \
                 the change and dux can write it to config.toml later."
                    .into(),
                Some(OperationState::Partial),
            );
        };
        if let Err(database_error) = super::write_project_action(&self.session_store, &revert) {
            return (
                StatusText::plain(format!(
                    "Putting the setting back in the session database failed too \
                     ({database_error:#}), so the database keeps the change and dux can write \
                     it to config.toml later."
                )),
                Some(OperationState::Partial),
            );
        }
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
            match &revert {
                ProjectPersistenceAction::UpdateDefaultProvider { provider, .. } => {
                    project.explicit_default_provider.clone_from(provider);
                }
                ProjectPersistenceAction::UpdateAutoReopen {
                    auto_reopen_agents, ..
                } => project.auto_reopen_agents = *auto_reopen_agents,
                ProjectPersistenceAction::UpdateStartupCommand {
                    startup_command, ..
                } => project.startup_command.clone_from(startup_command),
                ProjectPersistenceAction::ChangeEnv { changes, .. } => {
                    crate::storage::apply_env_changes(&mut project.env, changes);
                }
                ProjectPersistenceAction::Add { .. }
                | ProjectPersistenceAction::Remove { .. }
                | ProjectPersistenceAction::Delete { .. } => {}
            }
        }
        self.refresh_project_defaults();
        (
            "dux put the setting back as it was, so nothing changed; make the change again once \
             the file can be written."
                .into(),
            None,
        )
    }
}

/// How a followed change ended once adopted or undone, before the reload after it.
#[derive(Debug)]
enum LateEnd {
    /// The file holds it; `in_use` when memory or the workspace already took
    /// it, else memory takes it with the reload.
    Saved { in_use: bool },
    /// The file holds the provider settings, and the agents' stored references failed.
    ProvidersNotAdopted(String),
    /// The provider settings were put back; the sentence says why the save failed.
    PutBack(String),
    /// Committing the stored provider references failed, and so did putting the file back.
    PutBackFailed {
        commit_error: String,
        restore_error: String,
    },
    /// Not written: why, what came of the undo, and the state where notes cannot tell it.
    NotWritten {
        error: String,
        after: StatusText,
        state: Option<OperationState>,
    },
    /// A project removal not written, which `config.toml` still lists.
    ProjectBack { error: String },
}

impl LateEnd {
    /// Its tone, its sentence given `reload`, and the state where notes cannot tell it.
    fn told(
        self,
        subject: &StatusText,
        reload: &OwnReload,
    ) -> (StatusTone, StatusText, Option<OperationState>) {
        match self {
            Self::Saved { in_use } => match (reload, in_use) {
                (OwnReload::NotStarted(_), false) => (
                    StatusTone::Warning,
                    late_saved_sentence(subject, reload),
                    Some(OperationState::Partial),
                ),
                (OwnReload::NotStarted(why), true) => (
                    StatusTone::Warning,
                    crate::status_text![
                        "dux finished writing ",
                        subject,
                        format!(
                            " to config.toml and the change is in use, but dux could not start \
                             reloading config.toml ({why}), so reload the config to run with \
                             everything the file holds."
                        )
                    ],
                    Some(OperationState::Succeeded),
                ),
                _ => (StatusTone::Info, late_saved_sentence(subject, reload), None),
            },
            Self::ProvidersNotAdopted(error) => (
                StatusTone::Error,
                StatusText::plain(format!(
                    "{error}. {}; check each agent's provider before starting it again.",
                    reload_clause(reload)
                )),
                Some(OperationState::Partial),
            ),
            Self::PutBack(sentence) => (
                StatusTone::Error,
                StatusText::plain(format!("{sentence}{}", reload_note(reload))),
                Some(OperationState::Failed),
            ),
            Self::PutBackFailed {
                commit_error,
                restore_error,
            } => (
                StatusTone::Error,
                StatusText::plain(super::providers_save::put_back_failed_sentence(
                    &commit_error,
                    &restore_error,
                    reload,
                )),
                Some(OperationState::Partial),
            ),
            Self::NotWritten {
                error,
                after,
                state,
            } => (
                StatusTone::Error,
                crate::status_text![not_written(subject, &error, after), reload_note(reload)],
                state,
            ),
            Self::ProjectBack { error } => {
                let after = match reload {
                    OwnReload::NotStarted(why) => format!(
                        "config.toml still lists the project, so it comes back when config.toml \
                         is next reloaded, and any agents the removal deleted stay deleted; dux \
                         could not start that reload now ({why}), so reload the config, then \
                         remove the project again once the file can be written."
                    ),
                    _ => format!(
                        "config.toml still lists the project, so it comes back {}, and any \
                         agents the removal deleted stay deleted; remove it again once the file \
                         can be written.",
                        reload_when(reload)
                    ),
                };
                (
                    StatusTone::Error,
                    not_written(subject, &error, after.into()),
                    None,
                )
            }
        }
    }
}

fn not_written(subject: &StatusText, error: &str, after: StatusText) -> StatusText {
    crate::status_text![
        "dux could not write ",
        subject,
        format!(" to config.toml: {error}. "),
        after
    ]
}

/// What a change that ended without a plain success adds when the reload after
/// it could not start: a sentence of its own, or nothing.
fn reload_note(reload: &OwnReload) -> String {
    match reload {
        OwnReload::NotStarted(_) => format!(" {}.", reload_clause(reload)),
        OwnReload::Started | OwnReload::AfterTheRunningOne | OwnReload::AfterOtherWrites => {
            String::new()
        }
    }
}

/// `sentence` read as a clause inside another sentence: without its closing
/// period, and starting in lowercase unless its first word holds capitals of
/// its own, as an acronym does.
fn as_clause(sentence: &str) -> String {
    let trimmed = sentence.trim();
    let body = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let capitals = body
        .chars()
        .take_while(|c| !c.is_whitespace())
        .filter(|c| c.is_uppercase())
        .count();
    let mut chars = body.chars();
    match chars.next() {
        Some(first) if first.is_uppercase() && capitals == 1 => {
            first.to_lowercase().chain(chars).collect()
        }
        _ => body.to_string(),
    }
}

/// When dux reloads `config.toml`, as a clause, for a reload that will run.
fn reload_when(reload: &OwnReload) -> &'static str {
    match reload {
        OwnReload::Started => "when dux reloads config.toml now",
        OwnReload::NotStarted(_) => "when config.toml is next reloaded",
        OwnReload::AfterTheRunningOne => {
            "when dux reloads config.toml right after the reload already running"
        }
        OwnReload::AfterOtherWrites => {
            "when dux reloads config.toml once the other writes to the file still running end"
        }
    }
}

/// What dux does about reloading `config.toml`, as a clause that starts with "dux".
pub(super) fn reload_clause(reload: &OwnReload) -> String {
    match reload {
        OwnReload::Started => "dux is reloading config.toml".to_string(),
        OwnReload::AfterTheRunningOne => {
            "dux reloads config.toml right after the reload already running".to_string()
        }
        OwnReload::AfterOtherWrites => {
            "dux reloads config.toml once the other writes to the file still running end"
                .to_string()
        }
        OwnReload::NotStarted(why) => format!(
            "dux could not start reloading config.toml ({why}), so reload the config to run \
             with what the file holds"
        ),
    }
}

fn late_saved_sentence(subject: &StatusText, reload: &OwnReload) -> StatusText {
    match reload {
        OwnReload::Started => crate::status_text![
            "dux finished writing ",
            subject,
            " to config.toml and is reloading it, so the change is in use now."
        ],
        OwnReload::AfterTheRunningOne => crate::status_text![
            "dux finished writing ",
            subject,
            " to config.toml. The change is in use once dux reloads config.toml, which it does \
             right after the reload already running."
        ],
        OwnReload::AfterOtherWrites => crate::status_text![
            "dux finished writing ",
            subject,
            " to config.toml. The change is in use once dux reloads config.toml, which it does \
             when the other writes to the file still running end."
        ],
        OwnReload::NotStarted(why) => crate::status_text![
            "dux finished writing ",
            subject,
            format!(
                " to config.toml, but could not start reloading it ({why}), so the change is not \
                 in use yet. Reload the config to use it."
            )
        ],
    }
}

/// How a save a caller waited for came out, for a caller that answers in one
/// status: saved, not saved (with why), or followed (with the busy to show).
#[derive(Debug)]
pub enum WaitedSave {
    /// It is in `config.toml`.
    Saved,
    /// Nothing from it reached the file, nor will; why, as a clause.
    NotSaved(String),
    /// It is still being written; this status says so and its outcome follows on its key.
    StillWriting(StatusUpdate),
    /// Refused, nothing written: an earlier change to the same thing is still
    /// being written; the refusal says so.
    InTheWay(InTheWay),
}

/// How a save of the project list came out: project saves are never refused
/// this way, because the command that asks for one is admitted before it runs.
#[derive(Debug)]
pub enum ProjectSave {
    /// It is in `config.toml`.
    Saved,
    /// Nothing from it reached the file, nor will; why, as a clause.
    NotSaved(String),
    /// It is still being written; this status says so and its outcome follows on its key.
    StillWriting(StatusUpdate),
}

impl Engine {
    /// [`crate::config_queue::ConfigWriteQueue::save_eager`] of `config`, which memory
    /// has not taken: refused while what it changes is still being written, and a
    /// save that outlasts the wait followed under `subject` with a reload after it.
    pub fn save_config_waited(
        &mut self,
        config: crate::config::Config,
        subject: impl Into<StatusText>,
    ) -> WaitedSave {
        let admission = super::admission::config_admission(&self.config, &config);
        if let Err(in_the_way) = self.check_admission(&admission) {
            return WaitedSave::InTheWay(in_the_way);
        }
        match self.config_writer.save_eager(config.clone()) {
            Ok(()) => WaitedSave::Saved,
            Err(EagerSaveError::NotSaved(why)) => WaitedSave::NotSaved(why),
            Err(EagerSaveError::StillWriting(pending)) => {
                WaitedSave::StillWriting(self.follow_config_save(
                    pending,
                    subject,
                    LateSaveFollowUp::Reload,
                    config,
                    &admission.takes,
                ))
            }
        }
    }

    /// Save the project list, rebuilt from the workspace's projects, for `change`.
    pub fn persist_project_change(
        &mut self,
        change: ProjectChange<'_>,
        subject: impl Into<StatusText>,
    ) -> ProjectSave {
        let before = self.config.projects.clone();
        let mut projects = self
            .projects
            .iter()
            .map(super::project_to_project_config)
            .collect();
        self.keep_late_project_changes_out(&mut projects);
        self.config.projects = projects;
        self.save_project_change_waited(before, change, subject)
    }

    /// Save `config.projects`, which holds `change` and was `before` without it,
    /// each project whose change is still being written already kept as it was.
    /// A write that outlasts the wait puts `before` back until it ends, and
    /// the reload asked for once it ends starts any reload held for project
    /// writes.
    pub fn save_project_change_waited(
        &mut self,
        before: Vec<ProjectConfig>,
        change: ProjectChange<'_>,
        subject: impl Into<StatusText>,
    ) -> ProjectSave {
        match self.config_writer.save_eager(self.config.clone()) {
            Ok(()) => {
                self.start_reload_held_for_project_writes();
                ProjectSave::Saved
            }
            Err(EagerSaveError::NotSaved(why)) => {
                self.start_reload_held_for_project_writes();
                ProjectSave::NotSaved(why)
            }
            Err(EagerSaveError::StillWriting(pending)) => {
                let late = change.late();
                let mut was = self.config.clone();
                was.projects = before;
                let mut holds = super::admission::config_admission(&was, &self.config).takes;
                holds.push(Hold::exclusive(super::InFlightKey::ProjectEntry(
                    late.project_id().to_string(),
                )));
                let writes = std::mem::replace(&mut self.config, was);
                let follow_up = LateSaveFollowUp::Project(Box::new(late));
                ProjectSave::StillWriting(
                    self.follow_config_save(pending, subject, follow_up, writes, &holds),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::config::Config;
    use crate::config_write::ConfigFileLock;
    use crate::engine::test_support::test_engine;
    use crate::engine::{Command, Engine, EventReaction};
    use crate::statusline::StatusTone;
    use crate::worker::WorkerEvent;

    /// Reads `config.toml` through the real loader and brings the session
    /// database's projects to it, as the web server's surface does.
    #[derive(Debug)]
    struct FileReloadSurface;

    impl crate::engine::ConfigSurface for FileReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(&self, paths: crate::config::DuxPaths, worker_tx: mpsc::Sender<WorkerEvent>) {
            let guard = crate::engine::ReloadCompletionGuard::new(worker_tx);
            let reloaded = crate::config::load_config_for_reload(&paths)
                .map_err(|error| error.to_string())
                .and_then(|mut config| {
                    let store = crate::storage::SessionStore::open_live(&paths.sessions_db_path)
                        .map_err(|error| format!("{error:#}"))?;
                    crate::config_sync::reconcile_config_projects(&mut config, &store, |_| Ok(()))
                        .map_err(|error| format!("{error:#}"))?;
                    let reloaded = crate::project_browser::reload_project_list(&store, &config);
                    Ok(crate::worker::ReloadedConfig {
                        config,
                        silent_projects: reloaded
                            .as_ref()
                            .map_or_else(Vec::new, |reloaded| reloaded.silent.clone()),
                        projects: reloaded.map(|reloaded| reloaded.projects),
                    })
                });
            guard.complete_with_projects(reloaded);
        }

        fn recover_render(&self, config: &Config) -> String {
            crate::config_write::render_config_plain(config)
        }
    }

    fn slow_engine() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        engine
            .config_writer
            .set_eager_wait(Duration::from_millis(50));
        (engine, tmp)
    }

    /// The write a test starts from waits out the disk, however slow it is:
    /// the wait the change under test gets must not fail a test at setup.
    #[test]
    fn the_starting_config_is_written_whatever_the_disk_is_doing() {
        let (mut engine, _tmp) = slow_engine();
        engine.config_writer.set_eager_wait(Duration::ZERO);
        write_starting_config(&mut engine);
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(!text.is_empty(), "{text}");
    }

    /// Writes the config a test starts from: its setup waits out a loaded
    /// disk before the 50 ms wait the change under test is back.
    fn write_starting_config(engine: &mut Engine) {
        engine.config_writer.set_eager_wait(Duration::from_secs(30));
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");
        engine
            .config_writer
            .set_eager_wait(Duration::from_millis(50));
    }

    fn next_event(engine: &Engine, wanted: impl Fn(&WorkerEvent) -> bool) -> WorkerEvent {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the worker event arrives");
            if wanted(&event) {
                return event;
            }
        }
    }

    fn flatten(reaction: EventReaction) -> Vec<EventReaction> {
        match reaction {
            EventReaction::Multi(parts) => parts.into_iter().flat_map(flatten).collect(),
            other => vec![other],
        }
    }

    /// Ends the followed save and the reload after it, applying the reloaded
    /// config as a surface does; returns the save's final status.
    fn settle(engine: &mut Engine) -> crate::engine::StatusUpdate {
        let ended = next_event(engine, |e| matches!(e, WorkerEvent::ConfigSaveEnded { .. }));
        let outcome = flatten(engine.process_worker_event(ended))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("the save ends on a status");
        let ready = next_event(engine, |e| matches!(e, WorkerEvent::ConfigReloadReady(_)));
        for reaction in flatten(engine.process_worker_event(ready)) {
            if let EventReaction::ApplyReloadedConfig(config) = reaction {
                engine.apply_reloaded_config(*config).expect("apply");
            }
        }
        outcome
    }

    /// Preferences held up by another program's lock are answered as still being
    /// written, and once they land dux runs with them without a restart.
    #[test]
    fn preferences_written_late_are_in_use_once_they_land() {
        let (mut engine, _tmp) = slow_engine();
        let before = engine.config.ui.copy_on_select;
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire(crate::wire::WireCommand::SetSettings(
                crate::wire::SettingsPatch {
                    copy_on_select: Some(!before),
                    ..Default::default()
                },
            ))
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        assert_eq!(
            outcome.status.as_ref().map(|s| s.tone.as_str()),
            Some("busy")
        );
        drop(held);
        let ended = settle(&mut engine);
        assert_eq!(ended.tone, StatusTone::Info, "{ended:?}");
        assert_eq!(engine.config.ui.copy_on_select, !before);
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            text.contains(&format!("copy_on_select = {}", !before)),
            "{text}"
        );
    }

    /// Macros kept in memory while their write runs are put back to what the
    /// file holds when that write fails.
    #[test]
    fn a_late_write_that_fails_leaves_memory_as_the_file_has_it() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let mut macros = engine.config.macros.clone();
        macros.entries.insert(
            "late".into(),
            crate::config::MacroEntry {
                text: "echo late".into(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let reaction = engine
            .apply(Command::UpdateMacros { macros })
            .expect("accepted");
        let EventReaction::Status(busy) = reaction else {
            panic!("expected the busy, got {reaction:?}");
        };
        assert_eq!(busy.tone, StatusTone::Busy, "{busy:?}");
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.worker_tx.send(ended).unwrap();
        let ended = settle(&mut engine);
        assert_eq!(ended.tone, StatusTone::Error, "{ended:?}");
        assert!(!engine.config.macros.entries.contains_key("late"));
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(!text.contains("echo late"), "{text}");
    }

    /// While their write runs, macros stay out of memory, so a save made from
    /// memory then cannot write them; after a failed write a later save does not either.
    #[test]
    fn macros_whose_late_write_fails_are_never_written_afterwards() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let mut macros = engine.config.macros.clone();
        macros.entries.insert(
            "late".into(),
            crate::config::MacroEntry {
                text: "echo late".into(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        engine
            .apply(Command::UpdateMacros { macros })
            .expect("accepted");
        assert!(!engine.config.macros.entries.contains_key("late"));
        engine.config_writer.save_lazy(engine.config.clone());
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.config_writer.flush();
        engine.worker_tx.send(ended).unwrap();
        let ended = settle(&mut engine);
        assert_eq!(ended.tone, StatusTone::Error, "{ended:?}");
        engine.config.ui.copy_on_select = !engine.config.ui.copy_on_select;
        engine.config_writer.save_lazy(engine.config.clone());
        engine.config_writer.flush();
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(!text.contains("echo late"), "{text}");
    }

    /// A project add whose late write fails is taken back out of the workspace
    /// and the database, so neither a later save nor a reload writes it.
    #[test]
    fn a_project_add_whose_late_write_fails_is_never_written_afterwards() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let folder = tmp.path().join("late-project");
        std::fs::create_dir(&folder).unwrap();
        let project = crate::engine::test_support::sample_project("late", folder.to_str().unwrap());
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let reaction = engine
            .apply(Command::PersistProject {
                action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                    project: Box::new(project),
                    status_message: "Added.".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("accepted");
        assert!(
            flatten(reaction).iter().any(|reaction| matches!(
                reaction,
                EventReaction::Status(status) if status.tone == StatusTone::Busy
            )),
            "the add is followed"
        );
        assert!(engine.config.projects.iter().all(|p| p.id != "late"));
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.worker_tx.send(ended).unwrap();
        let ended = settle(&mut engine);
        assert_eq!(ended.tone, StatusTone::Error, "{ended:?}");
        assert!(
            ended.message.contains("took the project back out"),
            "{ended:?}"
        );
        assert!(engine.projects.iter().all(|p| p.id != "late"));
        assert!(
            engine
                .session_store
                .load_projects()
                .unwrap()
                .iter()
                .all(|p| p.id != "late")
        );
        engine.config_writer.set_eager_wait(Duration::from_secs(60));
        assert!(
            matches!(
                engine.persist_project_change(crate::engine::ProjectChange::Added("x"), "x"),
                crate::engine::ProjectSave::Saved
            ),
            "a later project save"
        );
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(!text.contains("late-project"), "{text}");
    }

    /// A project removal with agents whose late write fails is partly applied and
    /// stays so: the removal took the project and its agent out, the file still
    /// lists the project, and the record keeps what was true when it ended.
    #[test]
    fn a_project_removal_with_agents_whose_late_write_fails_keeps_its_record() {
        let (mut engine, tmp) = engine_with_two_projects();
        let mut session = crate::engine::test_support::sample_session("s-removed", "p1", "gone");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().join("p1-wt").to_string_lossy().into_owned();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::RemoveProject {
                    project_id: "p1".to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        let record = outcome.operation_id.expect("a record to wait on");
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        let view = engine
            .operations
            .view(&record, std::time::Instant::now())
            .expect("the record");
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(view.removed.contains(&"p1".to_string()), "{view:?}");
        assert!(view.removed.contains(&"s-removed".to_string()), "{view:?}");
        assert!(
            view.message.contains(
                "config.toml still lists the project, so it comes back when dux reloads \
                 config.toml now, and any agents the removal deleted stay deleted"
            ),
            "{view:?}"
        );
        assert!(
            engine.sessions.iter().all(|s| s.id != "s-removed"),
            "the removal deleted the agent"
        );
        assert!(
            engine.projects.iter().any(|p| p.id == "p1"),
            "the reload brought the project back"
        );
    }

    /// A project add whose late write fails while agents were created in it
    /// meanwhile kept the project, so the record is partly applied, not failed.
    #[test]
    fn a_project_add_kept_for_agents_made_meanwhile_is_partly_applied() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let folder = tmp.path().join("kept-project");
        std::fs::create_dir(&folder).unwrap();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::AddProject {
                    path: folder.to_string_lossy().into_owned(),
                    name: "kept".to_string(),
                    checked: Some(crate::route_checks::AddProjectChecked {
                        validated: folder.clone(),
                        branch: Some("main".to_string()),
                        base: "main".to_string(),
                    }),
                },
                crate::operations::OperationKind::ProjectAdd,
            )
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        let record = outcome.operation_id.expect("a record to wait on");
        let project_id = engine
            .projects
            .iter()
            .find(|project| project.path == folder.to_string_lossy())
            .expect("the added project")
            .id
            .clone();
        let session =
            crate::engine::test_support::sample_session("s-kept", &project_id, "kept-branch");
        engine.sessions.push(session);
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        let view = engine
            .operations
            .view(&record, std::time::Instant::now())
            .expect("the record");
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(
            view.message
                .contains("Agents were created in the project meanwhile, so dux kept it"),
            "{view:?}"
        );
    }

    /// A project add whose late write fails and which dux takes back out read as
    /// failed: it lists nothing as created, and its sentence says nothing changed.
    #[test]
    fn a_project_add_taken_back_out_after_its_late_write_fails_is_failed() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let folder = tmp.path().join("gone-project");
        std::fs::create_dir(&folder).unwrap();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::AddProject {
                    path: folder.to_string_lossy().into_owned(),
                    name: "gone".to_string(),
                    checked: Some(crate::route_checks::AddProjectChecked {
                        validated: folder.clone(),
                        branch: Some("main".to_string()),
                        base: "main".to_string(),
                    }),
                },
                crate::operations::OperationKind::ProjectAdd,
            )
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        let record = outcome.operation_id.expect("a record to wait on");
        let ended = fail_the_write(&engine, &tmp, held);
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        let view = engine
            .operations
            .view(&record, std::time::Instant::now())
            .expect("the record");
        assert_eq!(
            view.state,
            crate::operations::OperationState::Failed,
            "{view:?}"
        );
        assert!(view.created.is_empty(), "{view:?}");
        assert!(
            view.message
                .contains("took the project back out, so nothing changed"),
            "{view:?}"
        );
    }

    /// Releases `held` with the config folder read-only, so the write fails;
    /// returns the write's end, to send once the folder is writable again.
    fn fail_the_write(
        engine: &Engine,
        tmp: &crate::test_scratch::ScratchDir,
        held: ConfigFileLock,
    ) -> WorkerEvent {
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(engine, |e| matches!(e, WorkerEvent::ConfigSaveEnded { .. }));
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        ended
    }

    /// The record of a `p1` startup command whose late write fails after
    /// `prepare` ran, once the save and the reload after it have ended.
    fn late_setting_failure(
        prepare: impl FnOnce(&mut Engine),
    ) -> (
        Engine,
        crate::operations::OperationView,
        crate::test_scratch::ScratchDir,
    ) {
        let (mut engine, tmp) = engine_with_two_projects();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let crate::engine::ProjectSave::StillWriting(busy) =
            save_setting(&mut engine, startup_command("p1", "late"))
        else {
            panic!("the setting is followed");
        };
        let record = busy.key.expect("a record to wait on");
        prepare(&mut engine);
        let ended = fail_the_write(&engine, &tmp, held);
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        let view = engine
            .operations
            .view(&record, std::time::Instant::now())
            .expect("the record");
        (engine, view, tmp)
    }

    /// A setting whose late write fails and which dux cannot put back in the
    /// session database is partly applied: the database keeps the change.
    #[test]
    fn a_setting_the_database_keeps_after_its_late_write_fails_is_partly_applied() {
        let (engine, view, _tmp) = late_setting_failure(|engine| {
            let conn = rusqlite::Connection::open(&engine.paths.sessions_db_path).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_project_update BEFORE UPDATE ON projects \
                 BEGIN SELECT RAISE(ABORT, 'simulated db fault'); END;",
            )
            .unwrap();
        });
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(
            view.message
                .contains("Putting the setting back in the session database failed too"),
            "{view:?}"
        );
        assert_eq!(stored_startup(&engine, "p1").as_deref(), Some("late"));
        let (_, view, _other) = late_setting_failure(|engine| {
            engine.config.projects.retain(|p| p.id != "p1");
        });
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(
            view.message
                .contains("could not tell what the setting was before"),
            "{view:?}"
        );
    }

    /// A save that lands while a config reload is already running says dux
    /// reloads after that one, never that it is reloading now.
    #[test]
    fn a_late_save_landing_during_a_reload_says_when_dux_reloads() {
        let (mut engine, _tmp) = slow_engine();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        engine
            .apply_wire(crate::wire::WireCommand::SetSettings(
                crate::wire::SettingsPatch {
                    copy_on_select: Some(!engine.config.ui.copy_on_select),
                    ..Default::default()
                },
            ))
            .expect("accepted");
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        engine.reloading = true;
        let status = flatten(engine.process_worker_event(ended))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("the save ends on a status");
        assert_eq!(status.tone, StatusTone::Info, "{status:?}");
        assert!(!status.message.contains("is reloading"), "{status:?}");
        assert!(
            status
                .message
                .contains("right after the reload already running"),
            "{status:?}"
        );
    }

    /// Projects `p1` and `p2` in the workspace, the database and `config.toml`,
    /// saved with a wait long enough for a loaded disk; the wait is short after.
    fn engine_with_two_projects() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = slow_engine();
        engine.config_writer.set_eager_wait(Duration::from_secs(20));
        for id in ["p1", "p2"] {
            let folder = tmp.path().join(id);
            std::fs::create_dir(&folder).unwrap();
            let project = crate::engine::test_support::sample_project(id, folder.to_str().unwrap());
            engine
                .apply(Command::PersistProject {
                    action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                        project: Box::new(project),
                        status_message: "Added.".to_string().into(),
                    }),
                    status_op_id: None,
                })
                .expect("added");
        }
        engine
            .config_writer
            .set_eager_wait(Duration::from_millis(50));
        (engine, tmp)
    }

    fn startup_command(project: &str, command: &str) -> crate::worker::ProjectPersistenceAction {
        crate::worker::ProjectPersistenceAction::UpdateStartupCommand {
            project_id: project.to_string(),
            project_name: project.to_string(),
            startup_command: Some(command.to_string()),
        }
    }

    /// Saves a project setting as a surface does: the database first, then
    /// `config.toml` once the database answers.
    fn save_setting(
        engine: &mut Engine,
        action: crate::worker::ProjectPersistenceAction,
    ) -> crate::engine::ProjectSave {
        engine
            .apply(Command::PersistProject {
                action: Box::new(action),
                status_op_id: None,
            })
            .expect("accepted");
        let saved = next_event(engine, |e| {
            matches!(e, WorkerEvent::ProjectPersistenceCompleted { .. })
        });
        let WorkerEvent::ProjectPersistenceCompleted { action, .. } = &saved else {
            unreachable!()
        };
        let action = action.clone();
        let _ = engine.process_worker_event(saved);
        engine.persist_project_change(crate::engine::ProjectChange::of(&action), "the change")
    }

    fn stored_startup(engine: &Engine, project: &str) -> Option<String> {
        engine
            .session_store
            .load_projects()
            .unwrap()
            .into_iter()
            .find(|p| p.id == project)
            .and_then(|p| p.startup_command)
    }

    /// While a project's change is still being written, a second change to that
    /// project is refused and written nowhere; a change to another project goes ahead.
    #[test]
    fn a_second_change_to_a_project_still_being_written_is_refused() {
        let (mut engine, _tmp) = engine_with_two_projects();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        assert!(matches!(
            save_setting(&mut engine, startup_command("p1", "first")),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        let refused = engine
            .apply(Command::PersistProject {
                action: Box::new(startup_command("p1", "second")),
                status_op_id: None,
            })
            .expect_err("refused");
        let sentence = refused.to_string();
        assert!(sentence.contains("still being written"), "{sentence}");
        assert_eq!(
            crate::answer::reason_of(&refused).reason,
            crate::answer::Reason::InTheWay,
            "{sentence}"
        );
        assert_eq!(stored_startup(&engine, "p1").as_deref(), Some("first"));
        assert!(matches!(
            save_setting(&mut engine, startup_command("p2", "other")),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        drop(held);
        for _ in 0..2 {
            let ended = next_event(&engine, |e| {
                matches!(e, WorkerEvent::ConfigSaveEnded { .. })
            });
            let _ = engine.process_worker_event(ended);
        }
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(text.contains("startup_command = \"first\""), "{text}");
        assert!(text.contains("startup_command = \"other\""), "{text}");
        assert!(!text.contains("\"second\""), "{text}");
    }

    /// A project added while its write is still running stays in the file when a
    /// save of another project's setting, made meanwhile, is written after it.
    #[test]
    fn a_project_added_while_its_write_runs_stays_after_a_later_save() {
        let (mut engine, tmp) = engine_with_two_projects();
        let folder = tmp.path().join("late");
        std::fs::create_dir(&folder).unwrap();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let added = engine
            .apply_wire_operation(
                crate::wire::WireCommand::AddProject {
                    path: folder.to_string_lossy().into_owned(),
                    name: "late".to_string(),
                    checked: Some(crate::route_checks::AddProjectChecked {
                        validated: folder.clone(),
                        branch: Some("main".to_string()),
                        base: "main".to_string(),
                    }),
                },
                crate::operations::OperationKind::ProjectAdd,
            )
            .expect("accepted");
        assert!(added.still_writing, "{added:?}");
        let project_id = engine
            .projects
            .iter()
            .find(|project| project.path == folder.to_string_lossy())
            .expect("the added project")
            .id
            .clone();
        assert!(
            !engine.config.projects.iter().any(|p| p.id == project_id),
            "memory keeps the list it had before the add until its write ends"
        );
        assert!(matches!(
            save_setting(&mut engine, startup_command("p1", "late")),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        assert!(
            !engine.config.projects.iter().any(|p| p.id == project_id),
            "the later save is made while memory still lacks the project"
        );
        drop(held);
        for _ in 0..2 {
            let ended = next_event(&engine, |e| {
                matches!(e, WorkerEvent::ConfigSaveEnded { .. })
            });
            let _ = engine.process_worker_event(ended);
        }
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            text.contains("startup_command = \"late\""),
            "the later save landed: {text}"
        );
        assert!(
            text.contains(&folder.to_string_lossy().to_string()),
            "the later save keeps the project its own write is still adding:\n{text}"
        );
    }

    /// The refusal for a change made during a followed write names what that
    /// write saves as a chip, so the user knows what to wait for.
    #[test]
    fn the_refusal_for_a_write_in_the_way_names_it_as_a_chip() {
        let (mut engine, _tmp) = engine_with_two_projects();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let first = startup_command("p1", "first");
        assert!(matches!(
            engine.persist_project_change(
                crate::engine::ProjectChange::of(&first),
                crate::status_text!["the startup command of project ", q("p1")]
            ),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        let refused = engine
            .apply(Command::PersistProject {
                action: Box::new(startup_command("p1", "second")),
                status_op_id: None,
            })
            .expect_err("refused");
        let refusal = refused
            .downcast_ref::<crate::operations::InTheWay>()
            .expect("the refusal is an in-the-way write");
        let sentence = engine.terminal_refusal(refusal);
        let names: Vec<&str> = sentence
            .segments()
            .unwrap_or_else(|| panic!("flattened refusal {:?}", sentence.message()))
            .iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(names.contains(&"p1"), "{names:?} in {sentence:?}");
        drop(held);
    }

    /// A project setting whose late write fails is put back in the database and
    /// the workspace as `config.toml` still has it.
    #[test]
    fn a_project_setting_whose_late_write_fails_is_put_back() {
        let (mut engine, tmp) = engine_with_two_projects();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        assert!(matches!(
            save_setting(&mut engine, startup_command("p1", "late")),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.worker_tx.send(ended).unwrap();
        let ended = settle(&mut engine);
        assert!(ended.message.contains("put the setting back"), "{ended:?}");
        assert_eq!(stored_startup(&engine, "p1"), None);
        let p1 = engine.projects.iter().find(|p| p.id == "p1").unwrap();
        assert_eq!(p1.startup_command, None);
    }

    fn change_env(
        project: &str,
        changes: &[(&str, Option<&str>)],
    ) -> crate::worker::ProjectPersistenceAction {
        crate::worker::ProjectPersistenceAction::ChangeEnv {
            project_id: project.to_string(),
            project_name: project.to_string(),
            changes: changes
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.map(str::to_string)))
                .collect(),
        }
    }

    /// An environment change whose late write fails puts back exactly the
    /// variables it changed: a changed one to its earlier value, a removed one
    /// back, an added one away again, and the others as they were.
    #[test]
    fn an_environment_change_whose_late_write_fails_puts_back_only_its_variables() {
        let (mut engine, tmp) = engine_with_two_projects();
        engine.config_writer.set_eager_wait(Duration::from_secs(20));
        assert!(matches!(
            save_setting(
                &mut engine,
                change_env(
                    "p1",
                    &[
                        ("KEEP", Some("k")),
                        ("CHANGED", Some("old")),
                        ("GONE", Some("g"))
                    ]
                )
            ),
            crate::engine::ProjectSave::Saved
        ));
        engine
            .config_writer
            .set_eager_wait(Duration::from_millis(50));
        let before: std::collections::BTreeMap<String, String> =
            [("CHANGED", "old"), ("GONE", "g"), ("KEEP", "k")]
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();

        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        assert!(matches!(
            save_setting(
                &mut engine,
                change_env(
                    "p1",
                    &[
                        ("CHANGED", Some("new")),
                        ("GONE", None),
                        ("ADDED", Some("a"))
                    ]
                )
            ),
            crate::engine::ProjectSave::StillWriting(_)
        ));
        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        let ended = flatten(engine.process_worker_event(ended))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("the save ends on a status");
        assert!(ended.message.contains("put the setting back"), "{ended:?}");
        // Checked before the reload after it, which brings the database to
        // config.toml and would hide a put-back that missed a variable.
        let stored_env = |engine: &Engine| {
            engine
                .session_store
                .load_projects()
                .unwrap()
                .into_iter()
                .find(|p| p.id == "p1")
                .unwrap()
                .env
        };
        let memory_env = |engine: &Engine| {
            engine
                .projects
                .iter()
                .find(|p| p.id == "p1")
                .unwrap()
                .env
                .clone()
        };
        assert_eq!(stored_env(&engine), before);
        assert_eq!(memory_env(&engine), before);
    }

    /// A second change to a project made before the database has the first is
    /// refused the same way, so it can never land behind one still being written.
    #[test]
    fn a_second_change_to_a_project_still_being_saved_is_refused() {
        let (mut engine, _tmp) = engine_with_two_projects();
        engine
            .apply(Command::PersistProject {
                action: Box::new(startup_command("p1", "first")),
                status_op_id: None,
            })
            .expect("accepted");
        let refused = engine
            .apply(Command::PersistProject {
                action: Box::new(startup_command("p1", "second")),
                status_op_id: None,
            })
            .expect_err("refused");
        assert_eq!(
            crate::answer::reason_of(&refused).reason,
            crate::answer::Reason::InTheWay,
            "{refused}"
        );
        let saved = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ProjectPersistenceCompleted { .. })
        });
        let _ = engine.process_worker_event(saved);
        assert_eq!(stored_startup(&engine, "p1").as_deref(), Some("first"));
        engine
            .apply(Command::PersistProject {
                action: Box::new(startup_command("p1", "third")),
                status_op_id: None,
            })
            .expect("accepted once the first has ended");
    }

    /// A preference still being written refuses a second change to itself, not
    /// to another preference, and names a record that ends with the write.
    #[test]
    fn a_preference_still_being_written_refuses_only_a_change_to_itself() {
        let (mut engine, _tmp) = slow_engine();
        let copy = engine.config.ui.copy_on_select;
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let set = |patch: crate::wire::SettingsPatch| crate::wire::WireCommand::SetSettings(patch);
        let first = engine
            .apply_wire(set(crate::wire::SettingsPatch {
                copy_on_select: Some(!copy),
                ..Default::default()
            }))
            .expect("accepted");
        let record = first.still_writing_key.expect("a record to wait on");
        assert_eq!(
            engine
                .operations
                .view(&record, std::time::Instant::now())
                .map(|view| view.state),
            Some(crate::operations::OperationState::Running)
        );
        let refused = engine
            .apply_wire(set(crate::wire::SettingsPatch {
                copy_on_select: Some(copy),
                ..Default::default()
            }))
            .expect_err("refused");
        assert_eq!(
            crate::answer::reason_of(&refused).reason,
            crate::answer::Reason::InTheWay,
            "{refused}"
        );
        assert!(refused.to_string().contains(&record), "{refused}");
        let other = engine
            .apply_wire(set(crate::wire::SettingsPatch {
                mobile_accessory_bar: Some(!engine.config.ui.mobile_accessory_bar),
                ..Default::default()
            }))
            .expect("another preference goes ahead");
        assert!(other.still_writing, "{other:?}");
        drop(held);
        for _ in 0..2 {
            let ended = next_event(&engine, |e| {
                matches!(e, WorkerEvent::ConfigSaveEnded { .. })
            });
            let _ = engine.process_worker_event(ended);
        }
        assert_eq!(
            engine
                .operations
                .view(&record, std::time::Instant::now())
                .map(|view| view.state),
            Some(crate::operations::OperationState::Succeeded)
        );
    }

    /// A save whose follower thread cannot start is not reported as still being
    /// written: its record ends with the failure sentence, and nothing is left
    /// waiting on the key that path retires.
    #[test]
    fn a_save_whose_follower_cannot_start_is_not_still_being_written() {
        let (mut engine, _tmp) = slow_engine();
        write_starting_config(&mut engine);
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let before = engine.config.ui.copy_on_select;
        crate::engine::fail_next_worker_spawn();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::SetSettings(crate::wire::SettingsPatch {
                    copy_on_select: Some(!before),
                    ..Default::default()
                }),
                crate::operations::OperationKind::ConfigWrite,
            )
            .expect("accepted");
        drop(held);
        assert!(!outcome.still_writing, "{outcome:?}");
        assert_eq!(outcome.still_writing_key, None, "{outcome:?}");
        assert_eq!(
            engine.late_config_saves.command_left_writing(),
            None,
            "the retired key is not left for the wire command to report"
        );
        let status = outcome.status.expect("the failure sentence");
        assert_eq!(status.tone, "warning", "{status:?}");
        assert!(
            status
                .message
                .contains("could not start the worker that waits for it"),
            "{status:?}"
        );
        let record = outcome.operation_id.expect("a record to end");
        let view = record_view(&engine, &record);
        assert_ne!(
            view.state,
            crate::operations::OperationState::Running,
            "{view:?}"
        );
        assert!(
            view.message
                .contains("could not start the worker that waits for it"),
            "{view:?}"
        );
    }

    /// A followed save whose write does not end within its limit gets a final
    /// that says dux cannot tell yet, and its real outcome is still said later.
    #[test]
    fn a_followed_save_past_its_limit_ends_its_busy_and_says_the_outcome_later() {
        let (mut engine, _tmp) = slow_engine();
        engine
            .config_writer
            .set_late_limit(Duration::from_millis(200));
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire(crate::wire::WireCommand::SetSettings(
                crate::wire::SettingsPatch {
                    copy_on_select: Some(!engine.config.ui.copy_on_select),
                    ..Default::default()
                },
            ))
            .expect("accepted");
        let key = outcome.status.and_then(|s| s.key).expect("a keyed busy");
        let stalled = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveStalled { .. })
        });
        let finals = flatten(engine.process_worker_event(stalled));
        let Some(EventReaction::Status(stalled)) = finals.first() else {
            panic!("expected the busy's final, got {finals:?}");
        };
        assert_eq!(stalled.key.as_deref(), Some(key.as_str()));
        assert_eq!(stalled.tone, StatusTone::Warning);
        assert!(stalled.message.contains("cannot tell yet"), "{stalled:?}");
        drop(held);
        let later = settle(&mut engine);
        assert_eq!(later.tone, StatusTone::Info, "{later:?}");
        assert_eq!(later.key, None, "the busy already has its final");
    }

    /// Ends the followed save `ended` with a writer that cannot pause, so the
    /// reload after it cannot start; returns the save's final status.
    fn end_without_a_reload(
        engine: &mut Engine,
        ended: WorkerEvent,
    ) -> crate::engine::StatusUpdate {
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        let status = flatten(engine.process_worker_event(ended))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("the save ends on a status");
        assert!(!engine.reloading, "the reload did not start");
        status
    }

    /// The reload's refusal, as the clause the sentences quote.
    const RELOAD_REFUSED: &str = "(config writer is busy; please retry)";

    /// A preference that lands while dux cannot start reloading is written but
    /// not in use: the final warns, and the record reads partly applied.
    #[test]
    fn a_late_save_landing_when_the_reload_cannot_start_is_not_in_use() {
        let (mut engine, _tmp) = slow_engine();
        let before = engine.config.ui.copy_on_select;
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire(crate::wire::WireCommand::SetSettings(
                crate::wire::SettingsPatch {
                    copy_on_select: Some(!before),
                    ..Default::default()
                },
            ))
            .expect("accepted");
        let record = outcome.still_writing_key.expect("a record to wait on");
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        let status = end_without_a_reload(&mut engine, ended);
        assert_eq!(status.tone, StatusTone::Warning, "{status:?}");
        assert!(status.message.contains("not in use yet"), "{status:?}");
        assert!(status.message.contains(RELOAD_REFUSED), "{status:?}");
        assert_eq!(engine.config.ui.copy_on_select, before, "not in use");
        let view = engine
            .operations
            .view(&record, std::time::Instant::now())
            .expect("the record");
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
    }

    /// A project change that landed and is already in use while dux cannot start
    /// reloading config.toml warns, says the change is in use, and its record
    /// succeeds.
    #[test]
    fn a_project_change_in_use_when_the_reload_cannot_start_warns_and_succeeds() {
        let (mut engine, _tmp) = engine_with_two_projects();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let crate::engine::ProjectSave::StillWriting(busy) =
            save_setting(&mut engine, startup_command("p1", "late"))
        else {
            panic!("the setting is followed");
        };
        let record = busy.key.expect("a record to wait on");
        drop(held);
        let ended = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveEnded { .. })
        });
        let status = end_without_a_reload(&mut engine, ended);
        assert_eq!(status.tone, StatusTone::Warning, "{status:?}");
        assert!(
            status.message.contains(
                "dux finished writing the change to config.toml and the change is in use, but \
                 dux could not start reloading config.toml (config writer is busy; please \
                 retry), so reload the config to run with everything the file holds."
            ),
            "{status:?}"
        );
        let view = record_view(&engine, &record);
        assert_eq!(
            view.state,
            crate::operations::OperationState::Succeeded,
            "{view:?}"
        );
    }

    /// A change whose late write fails and is undone still says that dux could
    /// not start the reload after it, and what to do.
    #[test]
    fn a_late_write_that_fails_when_the_reload_cannot_start_says_so() {
        let (mut engine, tmp) = slow_engine();
        write_starting_config(&mut engine);
        let mut macros = engine.config.macros.clone();
        macros.entries.insert(
            "late".into(),
            crate::config::MacroEntry {
                text: "echo late".into(),
                surface: crate::config::MacroSurface::Agent,
            },
        );
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        engine
            .apply(Command::UpdateMacros { macros })
            .expect("accepted");
        let ended = fail_the_write(&engine, &tmp, held);
        let status = end_without_a_reload(&mut engine, ended);
        assert_eq!(status.tone, StatusTone::Error, "{status:?}");
        assert!(
            status.message.contains(&format!(
                "dux could not start reloading config.toml {RELOAD_REFUSED}, so reload the config"
            )),
            "{status:?}"
        );
    }

    /// Removes `project` through the wire with its write held, fails the write,
    /// and returns the record and the write's end, not yet processed.
    fn failed_late_removal(
        engine: &mut Engine,
        tmp: &crate::test_scratch::ScratchDir,
        project: &str,
    ) -> (String, WorkerEvent) {
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::RemoveProject {
                    project_id: project.to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        let record = outcome.operation_id.expect("a record to wait on");
        (record, fail_the_write(engine, tmp, held))
    }

    fn record_view(engine: &Engine, record: &str) -> crate::operations::OperationView {
        engine
            .operations
            .view(record, std::time::Instant::now())
            .expect("the record")
    }

    /// A failed removal whose reload cannot start keeps the project in its
    /// removed list, and says the reload could not start.
    #[test]
    fn a_project_removal_whose_reload_cannot_start_lists_the_project_removed() {
        let (mut engine, tmp) = engine_with_two_projects();
        let (record, ended) = failed_late_removal(&mut engine, &tmp, "p1");
        let status = end_without_a_reload(&mut engine, ended);
        assert!(
            status.message.contains(
                "config.toml still lists the project, so it comes back when config.toml is next \
                 reloaded, and any agents the removal deleted stay deleted; dux could not start \
                 that reload now"
            ),
            "{status:?}"
        );
        assert!(
            status
                .message
                .contains(&format!("could not start that reload now {RELOAD_REFUSED}")),
            "{status:?}"
        );
        let view = record_view(&engine, &record);
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(view.removed.contains(&"p1".to_string()), "{view:?}");
    }

    /// A failed removal whose reload cannot read `config.toml` never brings the
    /// project back, so its record still lists it removed.
    #[test]
    fn a_project_removal_whose_reload_fails_lists_the_project_removed() {
        let (mut engine, tmp) = engine_with_two_projects();
        let (record, ended) = failed_late_removal(&mut engine, &tmp, "p1");
        std::fs::write(&engine.paths.config_path, "not [ toml").unwrap();
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        assert!(engine.projects.iter().all(|p| p.id != "p1"));
        let view = record_view(&engine, &record);
        assert!(view.removed.contains(&"p1".to_string()), "{view:?}");
    }

    /// A failed removal that deleted no agents keeps its record as it ended even
    /// once the reload brings the project back: it still lists the project
    /// removed, reads partly applied, and keeps its sentence.
    #[test]
    fn a_project_removal_without_agents_keeps_its_record_once_the_project_is_back() {
        let (mut engine, tmp) = engine_with_two_projects();
        let (record, ended) = failed_late_removal(&mut engine, &tmp, "p2");
        let status = flatten(engine.process_worker_event(ended))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("the save ends on a status");
        assert!(
            status.message.contains(
                "config.toml still lists the project, so it comes back when dux reloads \
                 config.toml now, and any agents the removal deleted stay deleted"
            ),
            "{status:?}"
        );
        let ended = record_view(&engine, &record);
        assert_eq!(
            ended.state,
            crate::operations::OperationState::Partial,
            "{ended:?}"
        );
        assert!(ended.removed.contains(&"p2".to_string()), "{ended:?}");
        let ready = next_event(&engine, |e| matches!(e, WorkerEvent::ConfigReloadReady(_)));
        for reaction in flatten(engine.process_worker_event(ready)) {
            if let EventReaction::ApplyReloadedConfig(config) = reaction {
                engine.apply_reloaded_config(*config).expect("apply");
            }
        }
        assert!(engine.projects.iter().any(|p| p.id == "p2"));
        assert_eq!(record_view(&engine, &record), ended);
    }

    /// Adds a project through the wire with its write held; returns the record,
    /// the project's id, and the held lock.
    fn held_late_add(
        engine: &mut Engine,
        tmp: &crate::test_scratch::ScratchDir,
        name: &str,
    ) -> (String, String, ConfigFileLock) {
        write_starting_config(engine);
        let folder = tmp.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::AddProject {
                    path: folder.to_string_lossy().into_owned(),
                    name: name.to_string(),
                    checked: Some(crate::route_checks::AddProjectChecked {
                        validated: folder.clone(),
                        branch: Some("main".to_string()),
                        base: "main".to_string(),
                    }),
                },
                crate::operations::OperationKind::ProjectAdd,
            )
            .expect("accepted");
        assert!(outcome.still_writing, "{outcome:?}");
        let record = outcome.operation_id.expect("a record to wait on");
        let project_id = engine
            .projects
            .iter()
            .find(|project| project.path == folder.to_string_lossy())
            .expect("the added project")
            .id
            .clone();
        (record, project_id, held)
    }

    /// A project add whose late write fails and which the session database
    /// keeps is partly applied: it says so and still lists the project created.
    #[test]
    fn a_project_add_the_database_keeps_after_its_late_write_fails_is_partly_applied() {
        let (mut engine, tmp) = slow_engine();
        let (record, project_id, held) = held_late_add(&mut engine, &tmp, "stuck");
        let conn = rusqlite::Connection::open(&engine.paths.sessions_db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_project_delete BEFORE DELETE ON projects \
             BEGIN SELECT RAISE(ABORT, 'simulated db fault'); END;",
        )
        .unwrap();
        let ended = fail_the_write(&engine, &tmp, held);
        engine.worker_tx.send(ended).unwrap();
        let _ = settle(&mut engine);
        let view = record_view(&engine, &record);
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert!(
            view.message
                .contains("removing it from the session database failed too"),
            "{view:?}"
        );
        assert!(view.created.contains(&project_id), "{view:?}");
    }

    /// A reason read as a clause keeps an acronym or a capital inside its first
    /// word, lowers an ordinary opening word, and gives up one closing period.
    #[test]
    fn as_clause_keeps_acronyms_and_drops_one_period() {
        assert_eq!(super::as_clause("I/O error."), "I/O error");
        assert_eq!(
            super::as_clause("The config writer is busy."),
            "the config writer is busy"
        );
        assert_eq!(
            super::as_clause("The write stalled..."),
            "the write stalled.."
        );
    }

    /// A project add past its limit whose write then fails is taken back out:
    /// the record that waited past the stall reads failed and lists nothing.
    #[test]
    fn a_stalled_project_add_taken_back_out_reads_failed() {
        let (mut engine, tmp) = slow_engine();
        engine
            .config_writer
            .set_late_limit(Duration::from_millis(200));
        let (record, _, held) = held_late_add(&mut engine, &tmp, "stalled");
        let stalled = next_event(&engine, |e| {
            matches!(e, WorkerEvent::ConfigSaveStalled { .. })
        });
        let _ = engine.process_worker_event(stalled);
        let ended = fail_the_write(&engine, &tmp, held);
        engine.worker_tx.send(ended).unwrap();
        let later = settle(&mut engine);
        assert!(
            later.message.contains("took the project back out"),
            "{later:?}"
        );
        let view = record_view(&engine, &record);
        assert_eq!(
            view.state,
            crate::operations::OperationState::Failed,
            "{view:?}"
        );
        assert!(view.created.is_empty(), "{view:?}");
    }
}
