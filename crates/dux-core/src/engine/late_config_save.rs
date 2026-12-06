//! Following a `config.toml` save the writer had not finished when its caller
//! stopped waiting: a keyed busy now, its outcome when the write ends, and then
//! a reload, so dux runs with what the file holds. Until it ends, memory keeps
//! what it had, so no other save writes the change, and a failed change is undone.

use std::collections::HashMap;

use crate::config::ProjectConfig;
use crate::config_queue::{EagerSaveError, PendingConfigSave};
use crate::engine::{Engine, EventReaction, Final, HandlerStatusOp, ResolvedFinal, StatusUpdate};
use crate::model::ProviderKind;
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
    PutBackProviders,
    /// A change to the project list, which the session database already holds.
    Project(Box<LateProjectChange>),
}

/// A project change whose `config.toml` write is followed, with what undoes it.
#[derive(Debug)]
pub enum LateProjectChange {
    /// A project added to the database and the workspace.
    Added {
        /// The project added.
        project_id: String,
    },
    /// A project removed from the database and the workspace.
    Removed {
        /// Its place and entry in `config.toml`'s list before the removal, when it had one.
        kept: Option<(usize, ProjectConfig)>,
    },
    /// One project setting changed in the database and the workspace.
    Setting {
        /// The change.
        action: Box<ProjectPersistenceAction>,
        /// The project's entry in `config.toml`'s list before the change, when it had one.
        before: Option<ProjectConfig>,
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
            | ProjectPersistenceAction::UpdateEnv { .. } => Self::Setting(action),
        }
    }

    fn late(self, before: &[ProjectConfig]) -> LateProjectChange {
        match self {
            Self::Added(id) => LateProjectChange::Added {
                project_id: id.to_string(),
            },
            Self::Removed(id) => LateProjectChange::Removed {
                kept: before
                    .iter()
                    .position(|entry| entry.id == id)
                    .map(|index| (index, before[index].clone())),
            },
            Self::Setting(action) => LateProjectChange::Setting {
                before: before
                    .iter()
                    .find(|entry| entry.id == action_project_id(action))
                    .cloned(),
                action: Box::new(action.clone()),
            },
        }
    }
}

fn action_project_id(action: &ProjectPersistenceAction) -> &str {
    match action {
        ProjectPersistenceAction::Add { project, .. } => &project.id,
        ProjectPersistenceAction::Remove { project_id, .. }
        | ProjectPersistenceAction::Delete { project_id, .. }
        | ProjectPersistenceAction::UpdateDefaultProvider { project_id, .. }
        | ProjectPersistenceAction::UpdateAutoReopen { project_id, .. }
        | ProjectPersistenceAction::UpdateStartupCommand { project_id, .. }
        | ProjectPersistenceAction::UpdateEnv { project_id, .. } => project_id,
    }
}

/// `entry`'s field that `action` changes, set back to `before`'s.
fn restore_field(
    entry: &mut ProjectConfig,
    before: &ProjectConfig,
    action: &ProjectPersistenceAction,
) {
    match action {
        ProjectPersistenceAction::UpdateDefaultProvider { .. } => {
            entry.default_provider.clone_from(&before.default_provider);
        }
        ProjectPersistenceAction::UpdateAutoReopen { .. } => {
            entry.auto_reopen_agents = before.auto_reopen_agents;
        }
        ProjectPersistenceAction::UpdateStartupCommand { .. } => {
            entry.startup_command.clone_from(&before.startup_command);
        }
        ProjectPersistenceAction::UpdateEnv { .. } => entry.env.clone_from(&before.env),
        ProjectPersistenceAction::Add { .. }
        | ProjectPersistenceAction::Remove { .. }
        | ProjectPersistenceAction::Delete { .. } => {}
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
        ProjectPersistenceAction::UpdateEnv { .. } => ProjectPersistenceAction::UpdateEnv {
            project_id,
            project_name,
            env: before.env.clone(),
        },
        ProjectPersistenceAction::Add { .. }
        | ProjectPersistenceAction::Remove { .. }
        | ProjectPersistenceAction::Delete { .. } => return None,
    })
}

impl LateProjectChange {
    /// Leave this change out of `projects`, the list `config.toml` is saved from.
    fn keep_out_of(&self, projects: &mut Vec<ProjectConfig>) {
        match self {
            Self::Added { project_id } => projects.retain(|entry| &entry.id != project_id),
            Self::Removed {
                kept: Some((index, kept)),
            } => {
                if !projects.iter().any(|entry| entry.id == kept.id) {
                    projects.insert((*index).min(projects.len()), kept.clone());
                }
            }
            Self::Setting {
                action,
                before: Some(before),
            } => {
                if let Some(entry) = projects.iter_mut().find(|entry| entry.id == before.id) {
                    restore_field(entry, before, action);
                }
            }
            Self::Removed { kept: None } | Self::Setting { before: None, .. } => {}
        }
    }
}

/// A followed save's status op, what it saves, and what follows its end.
#[derive(Debug)]
pub struct LateConfigSave {
    op: HandlerStatusOp<()>,
    subject: StatusText,
    follow_up: LateSaveFollowUp,
    limit_seconds: u64,
    /// Its limit ran out with the write still running; its final has been shown.
    stalled: bool,
}

/// The config saves still being written after their callers stopped waiting.
#[derive(Debug, Default)]
pub struct LateConfigSaves {
    saves: HashMap<String, LateConfigSave>,
    /// A followed save ended, and the reload after it waits for the others to end.
    reload_owed: bool,
    /// The busy key of a save followed since the wire command now running began.
    left_writing: Option<String>,
}

impl LateConfigSaves {
    /// Whether the save under the busy `key` is still being written.
    pub fn contains_key(&self, key: &str) -> bool {
        self.saves.contains_key(key)
    }

    /// Whether no followed save is still running.
    pub fn is_empty(&self) -> bool {
        self.saves.is_empty()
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
    /// Follow a save the writer has not finished: register its keyed busy, wait on a
    /// worker thread, and return the busy to show. Its end arrives as `ConfigSaveEnded`.
    pub fn follow_config_save(
        &mut self,
        pending: PendingConfigSave,
        subject: impl Into<StatusText>,
        follow_up: LateSaveFollowUp,
    ) -> StatusUpdate {
        let subject = subject.into();
        let limit_seconds = pending.limit().as_secs();
        let op = crate::engine::status_op(still_writing_sentence(&subject))
            .resolve_in_handler(|(): &()| Final::clear())
            .with_scope(self.current_origin.clone());
        let key = op.id().to_string();
        let busy = self.begin_status_op(&op);
        self.late_config_saves.left_writing = Some(key.clone());
        let tx = self.worker_tx.clone();
        let waiting_key = key.clone();
        let spawned = std::thread::Builder::new()
            .name("dux-config-save-follow".into())
            .spawn(move || {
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
            self.retire_status_key(&key);
            return StatusUpdate::warning(crate::status_text![
                "dux cannot tell whether ",
                &subject,
                format!(
                    " will be written to config.toml: the write had not ended in time, and dux \
                     could not start the worker that waits for it ({error}). Reload the config \
                     in a few seconds to see what the file holds."
                )
            ])
            .with_key(key);
        }
        self.late_config_saves.saves.insert(
            key,
            LateConfigSave {
                op,
                subject,
                follow_up,
                limit_seconds,
                stalled: false,
            },
        );
        busy
    }

    /// Whether a provider save is still being written after its caller stopped waiting.
    pub(crate) fn provider_save_still_writing(&self) -> bool {
        self.late_config_saves.saves.values().any(|save| {
            matches!(
                save.follow_up,
                LateSaveFollowUp::Providers(_) | LateSaveFollowUp::PutBackProviders
            )
        })
    }

    /// Leave every project change still being written out of `projects`.
    pub fn keep_late_project_changes_out(&self, projects: &mut Vec<ProjectConfig>) {
        for save in self.late_config_saves.saves.values() {
            if let LateSaveFollowUp::Project(change) = &save.follow_up {
                change.keep_out_of(projects);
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
        let mut reactions = Vec::new();
        let (tone, text) = match (result, follow_up) {
            (Ok(()), LateSaveFollowUp::Providers(save)) => {
                match self.adopt_late_provider_save(*save) {
                    Ok(()) => (StatusTone::Info, self.late_saved_sentence(&subject)),
                    Err(error) => (
                        StatusTone::Error,
                        StatusText::plain(format!(
                            "{error}. dux is reloading config.toml; check each agent's provider \
                             before starting it again."
                        )),
                    ),
                }
            }
            (Ok(()), _) => (StatusTone::Info, self.late_saved_sentence(&subject)),
            (Err(error), follow_up) => (
                StatusTone::Error,
                self.undo_late_change(follow_up, &subject, error, &mut reactions),
            ),
        };
        let scope = op.scope().clone();
        if stalled {
            self.operations.finish_by_key(
                &stalled_key(key),
                tone,
                text.message(),
                None,
                std::time::Instant::now(),
            );
            let status = match tone {
                StatusTone::Info => StatusUpdate::info(text),
                _ => StatusUpdate::error(text),
            };
            reactions.insert(0, EventReaction::Status(status.with_scope(scope)));
        } else {
            let outcome = match tone {
                StatusTone::Info => Final::info(text),
                _ => Final::error(text),
            };
            reactions.insert(
                0,
                ResolvedFinal::new(key, outcome)
                    .with_scope(scope)
                    .into_reaction(),
            );
        }
        self.late_config_saves.reload_owed = true;
        if self.late_config_saves.saves.is_empty() {
            self.late_config_saves.reload_owed = false;
            reactions.push(
                self.reload_after_own_config_write(|engine| {
                    engine.apply(crate::engine::Command::ReloadConfig)
                })
                .unwrap_or_else(|error| {
                    EventReaction::Status(StatusUpdate::error(format!(
                        "dux could not reload config.toml after the write ended: {error:#}. \
                         Reload the config to run with what the file holds."
                    )))
                }),
            );
        }
        EventReaction::Multi(reactions)
    }

    fn late_saved_sentence(&self, subject: &StatusText) -> StatusText {
        if self.late_config_saves.saves.is_empty() {
            crate::status_text![
                "dux finished writing ",
                subject,
                " to config.toml and is reloading it, so the change is in use now."
            ]
        } else {
            crate::status_text![
                "dux finished writing ",
                subject,
                " to config.toml. The change is in use once dux reloads config.toml, which it \
                 does when the other writes to the file still running end."
            ]
        }
    }

    /// Undo a change whose followed write failed, so nothing writes it later, and
    /// say what came of it.
    fn undo_late_change(
        &mut self,
        follow_up: LateSaveFollowUp,
        subject: &StatusText,
        error: &str,
        reactions: &mut Vec<EventReaction>,
    ) -> StatusText {
        let failed = crate::status_text![
            "dux could not write ",
            subject,
            format!(" to config.toml: {error}. ")
        ];
        let after: StatusText = match follow_up {
            LateSaveFollowUp::Reload | LateSaveFollowUp::Providers(_) => {
                "Nothing changed; make the change again once the file can be written.".into()
            }
            LateSaveFollowUp::PutBackProviders => {
                "config.toml keeps the provider settings the failed save wrote, but the agents' \
                 stored providers were not updated; dux is reloading config.toml, so check each \
                 agent's provider before starting it again."
                    .into()
            }
            LateSaveFollowUp::Project(change) => match *change {
                LateProjectChange::Added { project_id } => {
                    reactions.push(EventReaction::RebuildLeftItems);
                    self.undo_late_project_add(&project_id)
                }
                LateProjectChange::Removed { .. } => {
                    "config.toml still lists the project, so it comes back when dux reloads \
                     config.toml now, without the agents the removal deleted; remove it again \
                     once the file can be written."
                        .into()
                }
                LateProjectChange::Setting { action, before } => {
                    reactions.push(EventReaction::RebuildLeftItems);
                    self.undo_late_project_setting(&action, before.as_ref())
                }
            },
        };
        crate::status_text![failed, after]
    }

    fn undo_late_project_add(&mut self, project_id: &str) -> StatusText {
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
            Ok(()) => "dux took the project back out, so nothing changed; add it again once the \
                       file can be written."
                .into(),
            Err(database_error) => StatusText::plain(format!(
                "dux took the project out of the list, but removing it from the session \
                 database failed too ({database_error:#}), so it can come back and be written \
                 to config.toml when dux next reads its projects."
            )),
        }
    }

    fn undo_late_project_setting(
        &mut self,
        action: &ProjectPersistenceAction,
        before: Option<&ProjectConfig>,
    ) -> StatusText {
        let Some((before, revert)) =
            before.and_then(|before| Some((before, reverting(action, before)?)))
        else {
            return "dux could not tell what the setting was before, so the session database \
                    keeps the change and dux can write it to config.toml later."
                .into();
        };
        if let Err(database_error) = super::write_project_action(&self.session_store, &revert) {
            return StatusText::plain(format!(
                "Putting the setting back in the session database failed too \
                 ({database_error:#}), so the database keeps the change and dux can write it \
                 to config.toml later."
            ));
        }
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == before.id) {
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
                ProjectPersistenceAction::UpdateEnv { env, .. } => project.env.clone_from(env),
                ProjectPersistenceAction::Add { .. }
                | ProjectPersistenceAction::Remove { .. }
                | ProjectPersistenceAction::Delete { .. } => {}
            }
        }
        self.refresh_project_defaults();
        "dux put the setting back as it was, so nothing changed; make the change again once \
         the file can be written."
            .into()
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
}

impl Engine {
    /// [`crate::config_queue::ConfigWriteQueue::save_eager`] of `config`, a save that
    /// outlasts the wait followed under `subject` with a reload after it. A project
    /// change still being written is left out of `config`'s projects.
    pub fn save_config_waited(
        &mut self,
        mut config: crate::config::Config,
        subject: impl Into<StatusText>,
    ) -> WaitedSave {
        self.keep_late_project_changes_out(&mut config.projects);
        match self.config_writer.save_eager(config) {
            Ok(()) => WaitedSave::Saved,
            Err(EagerSaveError::NotSaved(why)) => WaitedSave::NotSaved(why),
            Err(EagerSaveError::StillWriting(pending)) => WaitedSave::StillWriting(
                self.follow_config_save(pending, subject, LateSaveFollowUp::Reload),
            ),
        }
    }

    /// Save the project list, rebuilt from the workspace's projects, for `change`.
    pub fn persist_project_change(
        &mut self,
        change: ProjectChange<'_>,
        subject: impl Into<StatusText>,
    ) -> WaitedSave {
        let before = self.config.projects.clone();
        self.config.projects = self
            .projects
            .iter()
            .map(super::project_to_project_config)
            .collect();
        self.save_project_change_waited(before, change, subject)
    }

    /// Save `config.projects`, which holds `change` and was `before` without it. A
    /// write that outlasts the wait puts `before` back until it ends.
    pub fn save_project_change_waited(
        &mut self,
        before: Vec<ProjectConfig>,
        change: ProjectChange<'_>,
        subject: impl Into<StatusText>,
    ) -> WaitedSave {
        let mut projects = std::mem::take(&mut self.config.projects);
        self.keep_late_project_changes_out(&mut projects);
        self.config.projects = projects;
        match self.config_writer.save_eager(self.config.clone()) {
            Ok(()) => WaitedSave::Saved,
            Err(EagerSaveError::NotSaved(why)) => WaitedSave::NotSaved(why),
            Err(EagerSaveError::StillWriting(pending)) => {
                let follow_up = LateSaveFollowUp::Project(Box::new(change.late(&before)));
                self.config.projects = before;
                WaitedSave::StillWriting(self.follow_config_save(pending, subject, follow_up))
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

    /// Reads `config.toml` through the real loader, as the web server's surface does.
    #[derive(Debug)]
    struct FileReloadSurface;

    impl crate::engine::ConfigSurface for FileReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(&self, paths: crate::config::DuxPaths, worker_tx: mpsc::Sender<WorkerEvent>) {
            let guard = crate::engine::ReloadCompletionGuard::new(worker_tx);
            guard.complete(
                crate::config::load_config_for_reload(&paths).map_err(|error| error.to_string()),
            );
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
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");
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
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");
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
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");
        let folder = tmp.path().join("late-project");
        std::fs::create_dir(&folder).unwrap();
        let project = crate::engine::test_support::sample_project("late", folder.to_str().unwrap());
        let held = ConfigFileLock::acquire(&engine.paths.config_path).unwrap();
        let reaction = engine
            .apply(Command::PersistProject {
                action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                    project,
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
                crate::engine::WaitedSave::Saved
            ),
            "a later project save"
        );
        let text = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(!text.contains("late-project"), "{text}");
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
}
