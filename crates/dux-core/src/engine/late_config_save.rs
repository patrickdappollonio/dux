//! Following a `config.toml` save the writer was still writing when its caller
//! stopped waiting: a keyed busy now, its outcome when the write ends, and then
//! a reload, so dux runs with what the file holds.

use crate::config_queue::{EagerSaveError, PendingConfigSave};
use crate::engine::{Engine, EventReaction, Final, HandlerStatusOp, StatusUpdate};
use crate::status_text::StatusText;
use crate::worker::WorkerEvent;

/// What the engine does when a followed save ends, before the reload.
#[derive(Debug)]
pub enum LateSaveFollowUp {
    /// Nothing more: the reload brings memory to the file.
    Reload,
    /// A provider save, whose stored provider references follow it once it is written.
    Providers(Box<super::providers_save::LateProviderSave>),
}

/// A followed save's status op and what follows its end.
#[derive(Debug)]
pub struct LateConfigSave {
    op: HandlerStatusOp<Result<(), String>>,
    follow_up: LateSaveFollowUp,
}

/// The sentence for a save that is still being written, `subject` naming what it saves.
pub fn still_writing_sentence(subject: &StatusText) -> StatusText {
    crate::status_text![
        "dux is still writing ",
        subject,
        " to config.toml, because the disk is slow or another program holds the file; it says \
         here when the write ends."
    ]
}

impl Engine {
    /// Follow a save the writer is still writing: register its keyed busy, wait on a
    /// worker thread, and return the busy to show. Its end arrives as `ConfigSaveEnded`.
    pub fn follow_config_save(
        &mut self,
        pending: PendingConfigSave,
        subject: impl Into<StatusText>,
        follow_up: LateSaveFollowUp,
    ) -> StatusUpdate {
        let subject = subject.into();
        let ended = subject.clone();
        let op = crate::engine::status_op(still_writing_sentence(&subject))
            .resolve_in_handler(move |result: &Result<(), String>| match result {
                Ok(()) => Final::info(crate::status_text![
                    "dux finished writing ",
                    &ended,
                    " to config.toml and is reloading it, so the change is in use now."
                ]),
                Err(error) => Final::error(crate::status_text![
                    "dux could not write ",
                    &ended,
                    format!(
                        " to config.toml: {error}. It is reloading config.toml so it runs \
                         with what the file holds; make the change again once the file can \
                         be written."
                    )
                ]),
            })
            .with_scope(self.current_origin.clone());
        let key = op.id().to_string();
        let busy = self.begin_status_op(&op);
        let tx = self.worker_tx.clone();
        let waiting_key = key.clone();
        let spawned = std::thread::Builder::new()
            .name("dux-config-save-follow".into())
            .spawn(move || {
                let result = pending.wait();
                let _ = tx.send(WorkerEvent::ConfigSaveEnded {
                    key: waiting_key,
                    result,
                });
            });
        if let Err(error) = spawned {
            self.retire_status_key(&key);
            return StatusUpdate::warning(crate::status_text![
                "dux is still writing ",
                &subject,
                format!(
                    " to config.toml, but could not start the worker that waits for it: \
                     {error}. Reload the config in a few seconds to run with what the file holds."
                )
            ])
            .with_key(key);
        }
        self.late_config_saves
            .insert(key, LateConfigSave { op, follow_up });
        busy
    }

    /// Whether a provider save is still being written after its caller stopped waiting.
    pub(crate) fn provider_save_still_writing(&self) -> bool {
        self.late_config_saves
            .values()
            .any(|save| matches!(save.follow_up, LateSaveFollowUp::Providers(_)))
    }

    /// A followed save ended: its final, then the reload that brings memory to the file.
    pub(crate) fn finish_late_config_save(
        &mut self,
        key: &str,
        result: &Result<(), String>,
    ) -> EventReaction {
        let Some(LateConfigSave { op, follow_up }) = self.late_config_saves.remove(key) else {
            return EventReaction::Nothing;
        };
        let adopted = match (result, follow_up) {
            (Ok(()), LateSaveFollowUp::Providers(save)) => self.adopt_late_provider_save(*save),
            _ => Ok(()),
        };
        let outcome = match adopted {
            Ok(()) => op.resolve(result),
            Err(error) => crate::engine::ResolvedFinal::new(
                op.id(),
                Final::error(format!(
                    "{error}. dux is reloading config.toml; check each agent's provider \
                     before starting it again."
                )),
            )
            .with_scope(op.scope().clone()),
        }
        .into_reaction();
        let reload = self
            .reload_after_own_config_write(|engine| {
                engine.apply(crate::engine::Command::ReloadConfig)
            })
            .unwrap_or_else(|error| {
                EventReaction::Status(StatusUpdate::error(format!(
                    "dux could not reload config.toml after the write ended: {error:#}. \
                     Reload the config to run with what the file holds."
                )))
            });
        EventReaction::Multi(vec![outcome, reload])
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
    /// It is still being written; this busy says so and its outcome follows on its key.
    StillWriting(StatusUpdate),
}

impl Engine {
    /// [`crate::config_queue::ConfigWriteQueue::save_eager`] of `config`, a save that
    /// outlasts the wait followed under `subject` with a reload after it.
    pub fn save_config_waited(
        &mut self,
        config: crate::config::Config,
        subject: impl Into<StatusText>,
    ) -> WaitedSave {
        match self.config_writer.save_eager(config) {
            Ok(()) => WaitedSave::Saved,
            Err(EagerSaveError::NotSaved(why)) => WaitedSave::NotSaved(why),
            Err(EagerSaveError::StillWriting(pending)) => WaitedSave::StillWriting(
                self.follow_config_save(pending, subject, LateSaveFollowUp::Reload),
            ),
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
}
