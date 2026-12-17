//! Whether each configured provider's command can be found on this machine, and which known CLI
//! it runs, looked up off the UI thread and kept for every surface to read.
//!
//! A command that was looked for and not found is a warning wherever a provider is chosen or
//! launched; a CLI older than the first version dux keeps conversations for is only a quiet note.
//! Neither blocks anything: the provider stays selectable and a launch fails at launch time as it
//! would without them.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use super::events::EventReaction;
use super::{Engine, InFlightKey, spawn_worker::BackgroundWorkerSpec};
use crate::conversation::recognise::{CHECK_LIMIT, Recognition};
use crate::conversation::{CliIdentity, Version};
use crate::prose::Prose;
use crate::worker::WorkerEvent;

/// A provider whose command was not found when dux last looked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderCommandWarning {
    /// The program the provider runs, as `config.toml` names it.
    pub command: String,
    /// The provider's `install_hint`, when it has a non-blank one.
    pub install_hint: Option<String>,
}

impl ProviderCommandWarning {
    /// The whole warning, for a surface with room for a sentence: the command
    /// is not installed or was not detected, and how to install it when the
    /// provider says.
    pub fn sentence(&self) -> Prose {
        let mut sentence = Prose::new()
            .text("The command ")
            .name(&self.command)
            .text(" is not installed or was not detected.");
        if let Some(hint) = &self.install_hint {
            sentence.push_text(" Install it with: ");
            sentence.push_name(hint);
            sentence.push_text(".");
        }
        sentence
    }

    /// The short note a row carries where there is no room for the sentence.
    pub fn note(&self) -> Prose {
        Prose::new().name(&self.command).text(" not found")
    }

    /// The note with the provider's install hint after it, for a row with room
    /// for both; just the note when there is no hint.
    pub fn note_with_hint(&self) -> Prose {
        let mut note = self.note();
        if let Some(hint) = &self.install_hint {
            note.push_text(". Install it with: ");
            note.push_name(hint);
        }
        note
    }
}

/// The quiet sentence for a known CLI older than the first version dux keeps
/// each tab's conversation for.
fn too_old_sentence(command: &str, identity: &CliIdentity, first: &Version) -> Prose {
    Prose::new()
        .text("The command ")
        .name(command)
        .text(format!(
            " is {} {}, older than {}, the first version for which each tab keeps its own \
             conversation. Its tabs start the way any other command's do; update {} to have \
             each tab reopen its own conversation.",
            identity.cli.display_name(),
            identity.version,
            first,
            identity.cli.display_name(),
        ))
}

/// A tracked provider's command and `cli` setting: what decides which known CLI
/// it runs.
pub type ProviderCliKey = (String, Option<String>);

/// The key a tracked provider is recognised under; `None` for one that does not
/// track conversations, which is never asked.
pub(super) fn provider_cli_key(
    provider: &crate::config::ProviderCommandConfig,
) -> Option<ProviderCliKey> {
    provider.tracks_conversations().then(|| {
        (
            provider.command.clone(),
            provider.cli_setting().map(str::to_string),
        )
    })
}

/// What dux has learned about provider commands, and which commands the
/// answers cover.
#[derive(Clone, Debug, Default)]
pub struct ProviderCommandProbe {
    /// Whether each looked-up command was found, by command.
    found: HashMap<String, bool>,
    /// Which known CLI each tracked provider runs, by its key.
    recognised: HashMap<ProviderCliKey, Recognition>,
    /// The commands the latest look was dispatched for; a configured command
    /// outside it is looked for at the next tick.
    covered: BTreeSet<String>,
    /// The tracked providers the latest look asked about.
    covered_clis: BTreeSet<ProviderCliKey>,
    /// The `[agent_environment]` the latest look asked under.
    covered_environment: Option<crate::config::AgentEnvironmentConfig>,
    /// The global `[env]` the latest look asked under.
    covered_global_env: Option<std::collections::BTreeMap<String, String>>,
    /// Stamp of the latest look: a result carrying another one is discarded.
    generation: u64,
    /// When the latest look was dispatched, which the interval counts from.
    last_probe_at: Option<Instant>,
    /// Whether the look still running was already reported as stuck.
    stuck_logged: bool,
    /// The tracked providers the latest look gave no answer for, because it
    /// panicked or could not start: a start of one asks for a new look.
    unanswered: BTreeSet<ProviderCliKey>,
}

/// A look that runs this long without the interval being longer is stuck.
const STUCK_LOOK_FLOOR: Duration = Duration::from_secs(60);

/// A look that runs this many intervals is stuck, unless that is under the floor.
const STUCK_LOOK_INTERVALS: u32 = 4;

impl ProviderCommandProbe {
    /// What the latest look learned about the CLI behind `key`, or `None`
    /// before a look has covered it.
    pub(super) fn recognition(&self, key: &ProviderCliKey) -> Option<&Recognition> {
        self.recognised.get(key)
    }

    /// Record what a look would have learned about `key`, without running it.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn learn(&mut self, key: ProviderCliKey, recognition: Recognition) {
        self.recognised.insert(key, recognition);
    }

    /// The stamp the latest look's answer has to carry.
    #[cfg(test)]
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
}

impl Engine {
    /// The warning for the configured provider `provider`, or `None` when its command was found,
    /// has not been looked for yet, or the provider is not configured. Reads what the background
    /// look left; never touches the disk. A CLI too old to track is no warning.
    pub fn provider_command_warning(&self, provider: &str) -> Option<ProviderCommandWarning> {
        let config = self.config.providers.commands.get(provider)?;
        (self.provider_commands.found.get(&config.command) == Some(&false)).then(|| {
            ProviderCommandWarning {
                command: config.command.clone(),
                install_hint: config
                    .install_hint
                    .as_deref()
                    .map(str::trim)
                    .filter(|hint| !hint.is_empty())
                    .map(str::to_string),
            }
        })
    }

    /// The quiet note for the configured provider `provider` when its command was found and is a
    /// known CLI older than the first version dux keeps conversations for, else `None`. Shown
    /// where a provider's details are read and on a stopped tab's card, never as a warning.
    pub fn provider_tracking_note(&self, provider: &str) -> Option<Prose> {
        let config = self.config.providers.commands.get(provider)?;
        if self.provider_commands.found.get(&config.command) != Some(&true) {
            return None;
        }
        let identity = self
            .provider_commands
            .recognised
            .get(&provider_cli_key(config)?)?
            .identity()?;
        let first = identity.cli.first_tracked_version()?;
        (identity.version < first).then(|| too_old_sentence(&config.command, identity, &first))
    }

    /// Every configured provider with a warning, by provider name.
    pub fn provider_command_warnings(&self) -> std::collections::BTreeMap<String, Prose> {
        self.config
            .providers
            .commands
            .keys()
            .filter_map(|name| {
                self.provider_command_warning(name)
                    .map(|warning| (name.clone(), warning.sentence()))
            })
            .collect()
    }

    /// Every configured provider with a tracking note, by provider name.
    pub fn provider_tracking_notes(&self) -> std::collections::BTreeMap<String, Prose> {
        self.config
            .providers
            .commands
            .keys()
            .filter_map(|name| {
                self.provider_tracking_note(name)
                    .map(|note| (name.clone(), note))
            })
            .collect()
    }

    /// Look for the configured providers' commands again when one is not
    /// covered by the last look, or the configured interval has passed; the
    /// tick supplies the clock and the work runs on a worker.
    pub fn poll_provider_command_schedule(&mut self) {
        let interval = Duration::from_secs(u64::from(self.config.ui.provider_probe_interval_secs));
        self.log_stuck_provider_command_check(interval);
        let interval_due = !interval.is_zero()
            && self
                .provider_commands
                .last_probe_at
                .is_none_or(|at| at.elapsed() >= interval);
        if interval_due || self.provider_commands_changed_since_look() {
            self.spawn_provider_command_check();
        }
    }

    /// Write one line to `dux.log` once the running look outlasts [`STUCK_LOOK_INTERVALS`]
    /// intervals and the floor of a minute plus the version-check limit per provider asked; a
    /// later tick is silent.
    fn log_stuck_provider_command_check(&mut self, interval: Duration) {
        if self.provider_commands.stuck_logged
            || !self.is_in_flight(&InFlightKey::ProviderCommandCheck)
        {
            return;
        }
        let Some(started) = self.provider_commands.last_probe_at else {
            return;
        };
        let checks = u32::try_from(self.provider_commands.covered_clis.len()).unwrap_or(u32::MAX);
        let floor = STUCK_LOOK_FLOOR.saturating_add(CHECK_LIMIT.saturating_mul(checks));
        let limit = (interval * STUCK_LOOK_INTERVALS).max(floor);
        if started.elapsed() < limit {
            return;
        }
        self.provider_commands.stuck_logged = true;
        crate::logger::warn(&format!(
            "the provider command look has been running for {} seconds without an answer; \
             no new look starts until it ends, so provider warnings may be out of date",
            started.elapsed().as_secs()
        ));
    }

    fn configured_cli_keys(&self) -> BTreeSet<ProviderCliKey> {
        self.config
            .providers
            .commands
            .values()
            .filter_map(provider_cli_key)
            .collect()
    }

    /// Whether the configured commands and the commands the last look covered
    /// are different sets, a tracked provider's command or `cli` setting moved,
    /// or `[agent_environment]` or the global `[env]` changed.
    fn provider_commands_changed_since_look(&self) -> bool {
        if self.configured_cli_keys() != self.provider_commands.covered_clis
            || self.provider_commands.covered_environment.as_ref()
                != Some(&self.config.agent_environment)
            || self.provider_commands.covered_global_env.as_ref() != Some(&self.config.env)
        {
            return true;
        }
        let configured = || {
            self.config
                .providers
                .commands
                .values()
                .map(|provider| &provider.command)
        };
        let covered = &self.provider_commands.covered;
        configured().any(|command| !covered.contains(command))
            || covered
                .iter()
                .any(|command| !configured().any(|configured| configured == command))
    }

    /// Look for each configured provider's command on a worker, unless a look
    /// is still running: a look that hangs, say on a dead network folder in
    /// `PATH`, is not joined by another each interval. A command that changed
    /// meanwhile is looked for at the first tick after the running look ends.
    pub fn spawn_provider_command_check(&mut self) {
        if self.is_in_flight(&InFlightKey::ProviderCommandCheck) {
            return;
        }
        let commands: BTreeSet<String> = self
            .config
            .providers
            .commands
            .values()
            .map(|provider| provider.command.clone())
            .collect();
        self.provider_commands.generation = self.provider_commands.generation.wrapping_add(1);
        self.provider_commands.last_probe_at = Some(Instant::now());
        self.provider_commands.stuck_logged = false;
        self.provider_commands.covered.clone_from(&commands);
        let clis = self.configured_cli_keys();
        self.provider_commands.covered_clis.clone_from(&clis);
        let groups = self.config.agent_environment.clone();
        self.provider_commands.covered_environment = Some(groups.clone());
        let global_env = self.config.env.clone();
        self.provider_commands.covered_global_env = Some(global_env.clone());
        let generation = self.provider_commands.generation;
        // The generation, stamp and covered set are already recorded, so an
        // unspawnable worker is looked for again only when the interval passes
        // or a configured command changes; a panicking one reports an empty
        // answer, which clears the key and the warnings until the next look.
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "provider-command-check".into(),
                in_flight_key: Some(InFlightKey::ProviderCommandCheck),
                panic_event: Some(Box::new(move |_reason| {
                    WorkerEvent::ProviderCommandsChecked {
                        generation,
                        found: HashMap::new(),
                        recognised: HashMap::new(),
                    }
                })),
            },
            move |tx| {
                let found = commands
                    .into_iter()
                    .map(|command| {
                        let found = crate::config::provider_command_available(&command);
                        (command, found)
                    })
                    .collect();
                let recognised = clis
                    .into_iter()
                    .map(|key| {
                        let allowed = crate::agent_environment::AgentEnvironment::for_command(
                            &groups,
                            &key.0,
                            key.1.as_deref(),
                        );
                        let recognition = crate::conversation::recognise::recognise_in_look(
                            &key.0,
                            key.1.as_deref(),
                            &allowed,
                            &global_env,
                        );
                        (key, recognition)
                    })
                    .collect();
                let _ = tx.send(WorkerEvent::ProviderCommandsChecked {
                    generation,
                    found,
                    recognised,
                });
            },
        );
        if matches!(spawned, super::BackgroundSpawn::SpawnFailed) {
            // The empty answer a panic gives, after the caller has parked its
            // start, so no start waits for a look that never runs.
            let _ = self.worker_tx.send(WorkerEvent::ProviderCommandsChecked {
                generation,
                found: HashMap::new(),
                recognised: HashMap::new(),
            });
        }
    }

    /// Look again for a start of `config` when the latest look gave no answer
    /// for it, so a look that panicked or could not start leaves it untracked
    /// only until it is started again.
    pub(super) fn look_again_for_a_start(&mut self, config: &crate::config::ProviderCommandConfig) {
        if provider_cli_key(config)
            .is_some_and(|key| self.provider_commands.unanswered.contains(&key))
        {
            self.spawn_provider_command_check();
        }
    }

    /// Adopt a finished look. A browser holds the warnings in its bootstrap document, so it
    /// refetches when they moved; a terminal UI reads them live.
    pub(super) fn process_provider_commands_checked(
        &mut self,
        generation: u64,
        found: HashMap<String, bool>,
        recognised: HashMap<ProviderCliKey, Recognition>,
    ) -> EventReaction {
        self.clear_in_flight(&InFlightKey::ProviderCommandCheck);
        if generation != self.provider_commands.generation {
            return EventReaction::Nothing;
        }
        let before = (
            self.provider_command_warnings(),
            self.provider_tracking_notes(),
        );
        self.provider_commands.found = found;
        // A command the look gave no answer for runs as configured until the
        // next look, so no start waits for it; its next start asks for one.
        let mut recognised = recognised;
        self.provider_commands.unanswered.clear();
        for key in &self.provider_commands.covered_clis {
            if !recognised.contains_key(key) {
                recognised.insert(key.clone(), Recognition::Unanswered);
                self.provider_commands.unanswered.insert(key.clone());
            }
        }
        self.provider_commands.recognised = recognised;
        // A provider whose resume_args are the person's own is untracked before
        // its earlier conversations are seeded and any of its launches decided.
        let config_changed = self.announce_untracked_providers();
        // Earlier conversations get their rows before any launch of a newly
        // tracked provider is decided.
        self.seed_earlier_conversations();
        let mut reactions = self.dispatch_parked_launches();
        let now = (
            self.provider_command_warnings(),
            self.provider_tracking_notes(),
        );
        if config_changed || now != before {
            reactions.push(EventReaction::SettingsChanged);
        }
        EventReaction::of_all(reactions)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;
    use crate::config::ProviderCommandConfig;
    use crate::engine::test_support::test_engine;

    /// A provider named `name` whose command is the absolute path `command`.
    fn configure(engine: &mut Engine, name: &str, command: &Path, hint: Option<&str>) {
        engine.config.providers.commands.insert(
            name.to_string(),
            ProviderCommandConfig {
                command: command.to_string_lossy().into_owned(),
                install_hint: hint.map(str::to_string),
                ..Default::default()
            },
        );
    }

    fn install(path: &Path) {
        std::fs::write(path, "#!/bin/sh\n").expect("write the stand-in command");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
    }

    /// Run the look the engine asked for and apply its answer, the way the
    /// drain does, returning the reaction it produced.
    fn settle(engine: &mut Engine) -> EventReaction {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            let probe = matches!(event, WorkerEvent::ProviderCommandsChecked { .. });
            let reaction = engine.process_worker_event(event);
            if probe {
                return reaction;
            }
        }
        panic!("the provider command look never reported");
    }

    /// A stand-in at `path` that answers `--version` with `answer`.
    fn install_answering(path: &Path, answer: &str) {
        crate::conversation::test_scripts::write(path, &format!("echo '{answer}'\n"));
    }

    #[test]
    fn a_known_cli_too_old_to_track_carries_a_note_and_a_new_enough_one_does_not() {
        let old_dir = tempfile::tempdir().expect("tempdir");
        let new_dir = tempfile::tempdir().expect("tempdir");
        let old = old_dir.path().join("claude");
        install_answering(&old, "2.1.300 (Claude Code)");
        let new = new_dir.path().join("claude");
        install_answering(&new, "2.1.348 (Claude Code)");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "old", &old, None);
        configure(&mut engine, "new", &new, None);
        configure(&mut engine, "old-untracked", &old, None);
        engine
            .config
            .providers
            .commands
            .get_mut("old-untracked")
            .expect("configured")
            .track_conversations = Some(false);

        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));

        assert_eq!(
            engine.provider_command_warning("old"),
            None,
            "too old to track is a note and never the not-installed warning"
        );
        assert!(engine.provider_command_warnings().is_empty());
        assert_eq!(
            engine.provider_tracking_notes().keys().collect::<Vec<_>>(),
            ["old"]
        );
        assert!(
            engine.bootstrap().provider_warnings.is_empty(),
            "no warning icon reaches the browser"
        );
        let json = serde_json::to_value(engine.bootstrap()).expect("serialize");
        assert_eq!(
            json["provider_notes"]["old"],
            engine.provider_tracking_note("old").unwrap().to_json()
        );
        let note = engine.provider_tracking_note("old").expect("noted");
        assert_eq!(
            note.plain(),
            format!(
                "The command {} is Claude 2.1.300, older than 2.1.348, the first version for \
                 which each tab keeps its own conversation. Its tabs start the way any other \
                 command's do; update Claude to have each tab reopen its own conversation.",
                old.display()
            )
        );
        assert_eq!(engine.provider_tracking_note("new"), None);
        assert_eq!(
            engine.provider_tracking_note("old-untracked"),
            None,
            "a provider that does not track conversations needs no newer version"
        );
    }

    #[test]
    fn a_command_nobody_has_looked_for_carries_no_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        configure(&mut engine, "mine", &dir.path().join("absent"), None);
        assert_eq!(engine.provider_command_warning("mine"), None);
    }

    #[test]
    fn a_missing_command_is_warned_about_with_its_hint_and_a_found_one_is_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let present = dir.path().join("present");
        install(&present);
        let absent = dir.path().join("absent");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "here", &present, Some("brew install here"));
        configure(&mut engine, "gone", &absent, Some("  brew install gone "));
        configure(&mut engine, "bare", &absent, Some("   "));

        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));

        assert_eq!(engine.provider_command_warning("here"), None);
        let gone = engine.provider_command_warning("gone").expect("warned");
        assert_eq!(
            gone,
            ProviderCommandWarning {
                command: absent.to_string_lossy().into_owned(),
                install_hint: Some("brew install gone".to_string()),
            }
        );
        assert_eq!(
            gone.sentence().plain(),
            format!(
                "The command {} is not installed or was not detected. Install it with: brew install gone.",
                absent.display()
            )
        );
        assert_eq!(
            gone.note_with_hint().plain(),
            format!(
                "{} not found. Install it with: brew install gone",
                absent.display()
            )
        );
        let bare = engine.provider_command_warning("bare").expect("warned");
        assert!(matches!(
            bare,
            ProviderCommandWarning {
                install_hint: None,
                ..
            }
        ));
        assert_eq!(bare.note_with_hint().plain(), bare.note().plain());
        assert_eq!(
            bare.sentence().plain(),
            format!(
                "The command {} is not installed or was not detected.",
                absent.display()
            )
        );
        assert_eq!(engine.provider_command_warning("unconfigured"), None);
        let warnings = engine.provider_command_warnings();
        assert_eq!(
            warnings.keys().map(String::as_str).collect::<Vec<_>>(),
            ["bare", "gone"]
        );
    }

    #[test]
    fn installing_or_removing_a_command_is_seen_by_the_next_look_without_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tool = dir.path().join("tool");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "mine", &tool, None);

        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));
        assert!(engine.provider_command_warning("mine").is_some());

        install(&tool);
        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));
        assert_eq!(engine.provider_command_warning("mine"), None);

        std::fs::remove_file(&tool).expect("remove the command");
        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));
        assert!(engine.provider_command_warning("mine").is_some());
    }

    #[test]
    fn a_look_that_changes_nothing_a_browser_shows_asks_nobody_to_refetch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "mine", &dir.path().join("absent"), None);

        engine.spawn_provider_command_check();
        assert!(matches!(
            settle(&mut engine),
            EventReaction::SettingsChanged
        ));
        engine.spawn_provider_command_check();
        assert!(matches!(settle(&mut engine), EventReaction::Nothing));
    }

    #[test]
    fn an_answer_older_than_the_latest_look_is_discarded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        let absent = dir.path().join("absent");
        configure(&mut engine, "mine", &absent, None);
        engine.spawn_provider_command_check();
        let stale = engine.provider_commands.generation;
        engine.provider_commands.generation += 1;

        let reaction = engine.process_provider_commands_checked(
            stale,
            HashMap::from([(absent.to_string_lossy().into_owned(), false)]),
            HashMap::new(),
        );
        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.provider_command_warning("mine"), None);
    }

    /// How many finished looks reach the engine within `wait`, without
    /// applying them.
    fn finished_looks(engine: &Engine, wait: Duration) -> usize {
        let deadline = Instant::now() + wait;
        let mut looks = 0;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Ok(WorkerEvent::ProviderCommandsChecked { .. }) =
                engine.worker_rx.recv_timeout(left)
            {
                looks += 1;
            }
        }
        looks
    }

    #[test]
    fn a_look_asked_for_while_one_is_running_starts_no_second_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        engine.config.ui.provider_probe_interval_secs = 1;
        configure(&mut engine, "mine", &dir.path().join("absent"), None);

        engine.spawn_provider_command_check();
        let first = engine.provider_commands.generation;
        // The first look has not been adopted, as when it hangs on a dead
        // network folder in PATH: every later ask finds it still running.
        engine.provider_commands.last_probe_at = Instant::now().checked_sub(Duration::from_secs(5));
        engine.poll_provider_command_schedule();
        engine.spawn_provider_command_check();

        assert_eq!(engine.provider_commands.generation, first);
        assert_eq!(finished_looks(&engine, Duration::from_millis(500)), 1);
    }

    #[test]
    fn a_look_that_never_returns_is_logged_once_and_not_every_tick() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        engine.config.ui.provider_probe_interval_secs = 30;
        configure(&mut engine, "mine", &dir.path().join("absent"), None);
        engine.spawn_provider_command_check();

        let ((), quiet) =
            crate::logger::capture_for_test(|| engine.poll_provider_command_schedule());
        assert!(
            quiet.is_empty(),
            "a look just started is not stuck: {quiet:?}"
        );

        engine.provider_commands.last_probe_at =
            Instant::now().checked_sub(Duration::from_secs(600));
        let ((), lines) = crate::logger::capture_for_test(|| {
            engine.poll_provider_command_schedule();
            engine.poll_provider_command_schedule();
        });
        assert_eq!(lines.len(), 1, "one line per stuck look: {lines:?}");
        assert!(
            lines[0].contains("provider command look"),
            "the line says what is stuck: {}",
            lines[0]
        );
    }

    #[test]
    fn slow_version_checks_of_every_provider_are_not_a_stuck_look() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        engine.config.ui.provider_probe_interval_secs = 1;
        for name in ["a", "b", "c", "d", "e", "f"] {
            configure(&mut engine, name, &dir.path().join(name), None);
        }
        engine.spawn_provider_command_check();

        // Six checks that each use their whole limit take this long.
        engine.provider_commands.last_probe_at =
            Instant::now().checked_sub(STUCK_LOOK_FLOOR + CHECK_LIMIT * 5);
        let ((), lines) = crate::logger::capture_for_test(|| {
            engine.log_stuck_provider_command_check(Duration::from_secs(1));
        });
        assert!(lines.is_empty(), "{lines:?}");

        engine.provider_commands.last_probe_at =
            Instant::now().checked_sub(STUCK_LOOK_FLOOR + CHECK_LIMIT * 7);
        let ((), lines) = crate::logger::capture_for_test(|| {
            engine.log_stuck_provider_command_check(Duration::from_secs(1));
        });
        assert_eq!(lines.len(), 1, "a look past even that is stuck: {lines:?}");
    }

    #[test]
    fn a_finished_look_lets_the_next_ask_start_a_new_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "mine", &dir.path().join("absent"), None);

        engine.spawn_provider_command_check();
        settle(&mut engine);
        let first = engine.provider_commands.generation;
        engine.spawn_provider_command_check();

        assert_eq!(engine.provider_commands.generation, first + 1);
        settle(&mut engine);
    }

    #[test]
    fn the_tick_looks_again_when_a_providers_command_changes_and_not_otherwise() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        engine.config.ui.provider_probe_interval_secs = 0;
        configure(&mut engine, "mine", &dir.path().join("one"), None);

        engine.poll_provider_command_schedule();
        let first = engine.provider_commands.generation;
        assert_eq!(first, 1, "the first tick looks, as startup does");
        settle(&mut engine);
        engine.poll_provider_command_schedule();
        assert_eq!(
            engine.provider_commands.generation, first,
            "an interval of 0 and the same commands look at nothing"
        );

        configure(&mut engine, "mine", &dir.path().join("two"), None);
        engine.poll_provider_command_schedule();
        assert_eq!(engine.provider_commands.generation, first + 1);
        settle(&mut engine);
        engine.config.providers.commands.clear();
        engine.poll_provider_command_schedule();
        assert_eq!(
            engine.provider_commands.generation,
            first + 2,
            "a removed provider changes the set too"
        );
        settle(&mut engine);
        engine.config.agent_environment.passthrough = vec!["AWS_*".to_string()];
        engine.poll_provider_command_schedule();
        assert_eq!(
            engine.provider_commands.generation,
            first + 3,
            "a change of [agent_environment] looks again"
        );
        settle(&mut engine);
        engine
            .config
            .env
            .insert("WRAPPER_TOKEN".to_string(), "one".to_string());
        engine.poll_provider_command_schedule();
        assert_eq!(
            engine.provider_commands.generation,
            first + 4,
            "a change of [env] looks again"
        );
    }

    #[test]
    fn the_bootstrap_a_browser_fetches_carries_the_sentence_of_each_missing_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        configure(&mut engine, "gone", &dir.path().join("absent"), None);
        assert!(engine.bootstrap().provider_warnings.is_empty());

        engine.spawn_provider_command_check();
        settle(&mut engine);

        let json = serde_json::to_value(engine.bootstrap()).expect("serialize");
        assert_eq!(
            json["provider_warnings"]["gone"],
            engine
                .provider_command_warning("gone")
                .unwrap()
                .sentence()
                .to_json()
        );
    }

    #[test]
    fn the_tick_looks_again_once_the_interval_has_passed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        engine.config.providers.commands.clear();
        engine.config.ui.provider_probe_interval_secs = 30;
        configure(&mut engine, "mine", &dir.path().join("one"), None);
        engine.poll_provider_command_schedule();
        let first = engine.provider_commands.generation;
        settle(&mut engine);

        engine.poll_provider_command_schedule();
        assert_eq!(engine.provider_commands.generation, first);

        engine.provider_commands.last_probe_at =
            Instant::now().checked_sub(Duration::from_secs(31));
        engine.poll_provider_command_schedule();
        assert_eq!(engine.provider_commands.generation, first + 1);
    }
}
