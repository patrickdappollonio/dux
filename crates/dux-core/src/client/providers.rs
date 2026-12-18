//! `dux providers add`, `edit`, `rename`, `rm` and `set-default`: each reads the
//! whole provider set, changes one entry, and saves the whole set back, through a
//! running dux with its version check, or on `config.toml` when this machine runs
//! none. Both go through the one set of save rules and sentences.

use std::fmt::Write as _;

use serde::Deserialize;

use super::connect::Client;
use super::transport::{Method, Request};
use super::workspace::{IfAttached, with_force};
use super::{CliError, Exit};
use crate::config_resources::{self as resources, StoppedDux};
use crate::viewmodel::{ProviderEntryView, ProvidersView};
use crate::wire::{WireProviderEntry, WireProviderSettings};

const PROVIDERS_PATH: &str = "/api/v1/providers";

/// The settings a command names; each one left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// The program to run.
    pub command: Option<String>,
    /// The arguments every launch passes, replacing the ones there are.
    pub args: Option<Vec<String>>,
    /// The arguments a resumed launch adds, replacing the ones there are.
    pub resume_args: Option<Vec<String>>,
    /// How long a resumed launch may stay silent, in milliseconds; 0 turns it off.
    pub resume_wait_timeout_ms: Option<u64>,
    /// The install hint, or `Some(None)` to remove it.
    pub install_hint: Option<Option<String>>,
    /// Where scrolling goes.
    pub forward_scroll: Option<crate::config::ScrollForwarding>,
    /// How the web UI pastes a dropped file's path.
    pub file_drop_paste: Option<String>,
    /// The known CLI a wrapper runs, or `Some(None)` to let the command's name decide.
    pub cli: Option<Option<String>>,
    /// Whether each tab of a known CLI keeps its own conversation.
    pub track_conversations: Option<bool>,
    /// Whether dux shows the status each tab's CLI reports.
    pub track_status: Option<bool>,
    /// Codex only: whether dux passes its conversation hook.
    pub approval_hook: Option<bool>,
}

impl Settings {
    fn apply_to(&self, settings: &mut WireProviderSettings) {
        if let Some(command) = &self.command {
            settings.command.clone_from(command);
        }
        if let Some(args) = &self.args {
            settings.args.clone_from(args);
        }
        if let Some(args) = &self.resume_args {
            settings.resume_args.clone_from(args);
        }
        if let Some(timeout) = self.resume_wait_timeout_ms {
            settings.resume_wait_timeout_ms = timeout;
        }
        if let Some(hint) = &self.install_hint {
            settings.install_hint.clone_from(hint);
        }
        if let Some(forward) = self.forward_scroll {
            settings.forward_scroll = forward;
        }
        if let Some(paste) = &self.file_drop_paste {
            settings.web_dragdrop_paste = Some(paste.clone());
        }
        if let Some(cli) = &self.cli {
            settings.cli.clone_from(cli);
        }
        if let Some(track) = self.track_conversations {
            settings.track_conversations = track;
        }
        if let Some(track) = self.track_status {
            settings.track_status = track;
        }
        if let Some(hook) = self.approval_hook {
            settings.approval_hook = hook;
        }
    }
}

/// One provider change, as a command asks for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Add a provider.
    Add {
        /// Its name.
        name: String,
        /// Its settings; `command` is required.
        settings: Settings,
    },
    /// Change an existing provider's settings.
    Edit {
        /// Its name.
        name: String,
        /// The settings to change.
        settings: Settings,
        /// Start from the values dux ships, before `settings` are applied.
        restore_shipped: bool,
    },
    /// Rename a provider of the user's own.
    Rename {
        /// Its name now.
        from: String,
        /// Its new name.
        to: String,
    },
    /// Remove a provider of the user's own.
    Remove {
        /// Its name.
        name: String,
        /// The provider that becomes the default for new agents.
        new_default: Option<String>,
    },
    /// Make a provider the default for new agents.
    SetDefault {
        /// Its name.
        name: String,
    },
}

/// Where a change is read from and saved to.
#[derive(Clone, Copy, Debug)]
pub enum Place<'a> {
    /// A running dux.
    Dux(&'a Client),
    /// This machine's `config.toml`, with no dux running.
    File(&'a StoppedDux<'a>),
}

/// A change ready to be asked about and saved.
#[derive(Clone, Debug)]
pub struct Planned {
    /// Printed before the question: what the change cannot see or reach.
    pub notice: Option<String>,
    /// The question asked before it is saved, naming what it changes.
    pub question: String,
    entries: Vec<WireProviderEntry>,
    default_provider: Option<String>,
    version: Option<String>,
    /// The provider the command edits, whose settings are written as sent.
    edited: Option<String>,
}

/// Read the provider set as `place` holds it.
///
/// # Errors
///
/// Fails when the running dux cannot be reached or refuses, or the file cannot be read.
pub fn read(place: Place<'_>) -> Result<ProvidersView, CliError> {
    match place {
        Place::Dux(client) => client.get_json(PROVIDERS_PATH),
        Place::File(stopped) => resources::read(&stopped.paths().config_path)
            .map(|file| resources::providers_view(&file))
            .map_err(|error| CliError::new(Exit::Failed, error)),
    }
}

fn kept(entry: &ProviderEntryView) -> WireProviderEntry {
    WireProviderEntry {
        name: entry.name.clone(),
        renamed_from: None,
        is_new: false,
        settings: WireProviderSettings::from(&entry.settings),
    }
}

fn find<'a>(view: &'a ProvidersView, name: &str) -> Result<&'a ProviderEntryView, CliError> {
    view.providers
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| {
            CliError::new(
                Exit::Failed,
                format!("No provider is named {name}; \"dux providers ls\" lists them."),
            )
        })
}

fn refuse_taken(view: &ProvidersView, name: &str, then: &str) -> Result<(), CliError> {
    if view.providers.iter().any(|entry| entry.name == name) {
        return Err(CliError::new(
            Exit::Failed,
            format!("A provider named {name} already exists, so {then}"),
        ));
    }
    Ok(())
}

/// `a`, `a and b`, `a, b and c`.
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// What uses `entry` as a question names it, and whether any of it is running.
fn uses(entry: &ProviderEntryView) -> (Vec<String>, bool) {
    let usage = &entry.usage;
    let mut items: Vec<String> = usage
        .projects
        .iter()
        .map(|project| format!("project {}", project.name))
        .collect();
    let running = |running: bool| if running { " (running)" } else { "" };
    items.extend(
        usage
            .agents
            .iter()
            .map(|agent| format!("agent {}{}", agent.name, running(agent.running))),
    );
    items.extend(
        usage
            .tabs
            .iter()
            .map(|tab| format!("a tab on agent {}{}", tab.agent_name, running(tab.running))),
    );
    let any_running =
        usage.agents.iter().any(|agent| agent.running) || usage.tabs.iter().any(|tab| tab.running);
    (items, any_running)
}

/// What a stopped dux's file edit cannot reach, for a change that moves what used `entry`;
/// `None` through a running dux, or for a built-in provider, which is never moved.
fn sessions_unseen(place: Place<'_>, entry: &ProviderEntryView) -> Option<String> {
    let Place::File(stopped) = place else {
        return None;
    };
    (!entry.built_in).then(|| {
        format!(
            "dux is not running, so this changes {path} alone. Agents and tabs are kept in \
             dux's session database, which only a running dux changes: any that use {name} \
             keep that name, and when dux starts it runs the default provider for new agents \
             in its place and says so. A project that config.toml lists without a default \
             provider, or does not list at all, takes its default provider from that database \
             when dux starts, so it may keep {name} the same way.",
            path = stopped.paths().config_path.display(),
            name = entry.name
        )
    })
}

fn plan_add(
    view: &ProvidersView,
    planned: &mut Planned,
    name: &str,
    settings: &Settings,
) -> Result<String, CliError> {
    refuse_taken(
        view,
        name,
        &crate::prose::Prose::new()
            .text("change it with ")
            .quoted(format!("dux providers edit {name}"))
            .text(".")
            .plain(),
    )?;
    let mut new = WireProviderSettings {
        command: String::new(),
        args: Vec::new(),
        resume_args: Vec::new(),
        resume_wait_timeout_ms: 0,
        install_hint: None,
        forward_scroll: crate::config::ScrollForwarding::Auto,
        web_dragdrop_paste: None,
        cli: None,
        track_conversations: true,
        track_status: true,
        approval_hook: true,
    };
    settings.apply_to(&mut new);
    let question = format!("Add provider {name}, which runs {}", new.command.trim());
    planned.entries.push(WireProviderEntry {
        name: name.to_string(),
        renamed_from: None,
        is_new: true,
        settings: new,
    });
    Ok(question)
}

fn plan_rename(
    view: &ProvidersView,
    planned: &mut Planned,
    place: Place<'_>,
    from: &str,
    to: &str,
) -> Result<String, CliError> {
    let entry = find(view, from)?;
    refuse_taken(
        view,
        to,
        &format!("{from} cannot take its name; choose another name."),
    )?;
    if let Some(slot) = planned.entries.iter_mut().find(|slot| slot.name == from) {
        slot.name = to.to_string();
        slot.renamed_from = Some(from.to_string());
    }
    planned.notice = sessions_unseen(place, entry);
    let (mut items, _) = uses(entry);
    if entry.usage.is_default {
        items.insert(0, "the default for new agents".to_string());
    }
    Ok(if items.is_empty() {
        format!("Rename provider {from} to {to}")
    } else {
        format!(
            "Rename provider {from} to {to}, moving {} to {to} with it",
            listed(&items)
        )
    })
}

fn plan_remove(
    view: &ProvidersView,
    planned: &mut Planned,
    place: Place<'_>,
    name: &str,
    new_default: Option<&str>,
) -> Result<String, CliError> {
    let entry = find(view, name)?;
    planned.entries.retain(|slot| slot.name != name);
    planned.default_provider = new_default.map(str::to_string);
    planned.notice = sessions_unseen(place, entry);
    let mut question = format!("Remove provider {name}");
    if let Some(next) = new_default {
        let _ = write!(question, ", making {next} the default for new agents");
    }
    let (items, any_running) = uses(entry);
    if !items.is_empty() {
        let target = new_default.unwrap_or(&view.default_provider);
        let _ = write!(question, ", and move {} to {target}", listed(&items));
    }
    if any_running {
        let _ = write!(question, "; running ones keep {name} until they restart");
    }
    Ok(question)
}

/// Plan `change` on the set `view`, read from `place`: what to ask and what to save.
///
/// # Errors
///
/// Fails when the change names a provider the set lacks, or one it already has, or
/// when a save of it would be refused, with the save's own sentence; removing the
/// default for new agents without naming the one that takes its place is a usage error.
pub fn plan(view: &ProvidersView, change: &Change, place: Place<'_>) -> Result<Planned, CliError> {
    let mut planned = Planned {
        notice: None,
        question: String::new(),
        entries: view.providers.iter().map(kept).collect(),
        default_provider: None,
        version: Some(view.version.clone()),
        edited: match change {
            Change::Edit { name, .. } => Some(name.clone()),
            _ => None,
        },
    };
    planned.question = match change {
        Change::Add { name, settings } => plan_add(view, &mut planned, name, settings)?,
        Change::Edit {
            name,
            settings,
            restore_shipped,
        } => {
            let entry = find(view, name)?;
            let start = if *restore_shipped {
                entry.shipped.as_ref().ok_or_else(|| {
                    CliError::new(
                        Exit::Failed,
                        format!(
                            "Provider {name} is your own, not one dux ships, so it has no \
                             shipped values to put back."
                        ),
                    )
                })?
            } else {
                &entry.settings
            };
            let mut changed = WireProviderSettings::from(start);
            settings.apply_to(&mut changed);
            if let Some(slot) = planned.entries.iter_mut().find(|slot| slot.name == *name) {
                slot.settings = changed;
            }
            if *restore_shipped {
                format!("Put back the values dux ships for provider {name}")
            } else {
                format!("Change the settings of provider {name}")
            }
        }
        Change::Rename { from, to } => plan_rename(view, &mut planned, place, from, to)?,
        Change::Remove { name, new_default } => {
            plan_remove(view, &mut planned, place, name, new_default.as_deref())?
        }
        Change::SetDefault { name } => {
            planned.default_provider = Some(name.clone());
            format!("Make provider {name} the default for new agents")
        }
    };
    crate::engine::check_provider_change(
        view,
        &planned.entries,
        planned.default_provider.clone(),
    )
    .map_err(|refusal| match refusal.downcast_ref::<crate::engine::DefaultRemoved>() {
        Some(crate::engine::DefaultRemoved(name)) => CliError::new(
            Exit::Usage,
            format!(
                "Provider {name} is the default for new agents, so removing it needs --default \
                 naming the provider that takes its place."
            ),
        ),
        None => CliError::new(Exit::Failed, format!("{refusal:#}")),
    })?;
    Ok(planned)
}

/// Save `planned` through the running dux, refused as changed when the set is no
/// longer the one it was planned on; prints the dux's own sentence. A save still
/// being written is waited for, up to `wait`, and prints how it ended.
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses the change, when the write
/// fails, or when whether it was saved is unknown.
pub fn send(
    client: &Client,
    planned: &Planned,
    if_attached: IfAttached,
    wait: std::time::Duration,
) -> Result<String, CliError> {
    #[derive(Deserialize)]
    struct Saved {
        message: String,
    }
    let body = serde_json::json!({
        "providers": planned.entries,
        "default_provider": planned.default_provider,
        "version": planned.version,
    });
    let reply = client.send(Request {
        method: Method::Put,
        path: with_force(PROVIDERS_PATH.to_string(), if_attached),
        body: Some(body.to_string().into_bytes()),
        bearer: None,
        timeout: None,
    })?;
    if reply.status == 200 {
        return serde_json::from_slice::<Saved>(&reply.body)
            .map(|saved| format!("{}\n", saved.message))
            .map_err(|_| {
                client.error(
                    Exit::Unknown,
                    "took the change and answered something this client cannot read, so whether \
                     it was saved is unknown.\nCheck before running it again.",
                )
            });
    }
    if reply.status == 202 {
        let (_, record) = super::workspace::wait_for_the_write(client, &reply, wait)?;
        if record.state == super::wait::RecordState::Succeeded {
            return Ok(format!("{}\n", record.message));
        }
        return Err(CliError::new(Exit::Failed, record.message));
    }
    if reply.status == 409 && answered_changed(&reply) {
        return Err(CliError::new(
            Exit::Refused,
            "The provider list changed after this command read it, so nothing was saved.\nRun \
             the command again to make the change on the list as it is now.",
        ));
    }
    Err(client
        .unexpected_change_reply(&reply)
        .unwrap_or_else(|| client.refusal(&reply)))
}

/// Whether `reply` states that the set changed after it was read; its sentence
/// is the browser dialog's.
fn answered_changed(reply: &super::transport::Response) -> bool {
    crate::client::stated::Answered::read(reply)
        .is_some_and(|answered| answered.reason == crate::answer::Reason::Changed)
}

/// Save `planned` in the file while no dux runs, under the running dux's rules.
///
/// # Errors
///
/// Fails when those rules refuse the change, or the file cannot be read or written.
pub fn write(stopped: &StoppedDux<'_>, planned: &Planned) -> Result<String, CliError> {
    let (message, written) = resources::save_providers_in_file(
        stopped,
        &planned.entries,
        planned.default_provider.clone(),
        planned.edited.as_deref(),
    )
    .map_err(|error| CliError::new(Exit::Failed, format!("{error:#}")))?;
    if !written {
        return Ok(format!("{message}\n"));
    }
    Ok(format!(
        "{message}\nSaved in {}. dux is not running, so it applies the next time dux starts.\n",
        stopped.paths().config_path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::test_server::{FakeDux, Reply, Seen, private_dir};

    const SETTINGS: &str = r#"{"command":"x","args":[],"resume_args":[],
        "resume_wait_timeout_ms":0,"install_hint":null,"forward_scroll":false,
        "web_dragdrop_paste":"bare"}"#;

    /// Settings of a provider that tracks neither conversations nor status.
    const UNTRACKED: &str = r#"{"command":"x","args":[],"resume_args":[],
        "resume_wait_timeout_ms":0,"install_hint":null,"forward_scroll":false,
        "web_dragdrop_paste":"bare","track_conversations":false,"track_status":false}"#;

    /// The set a running dux lists: the providers dux ships, and `mine`, the default
    /// for new agents, which a project, a running agent and a tab on another agent use.
    fn listed() -> String {
        let mut shipped = String::new();
        for (name, _) in crate::config::default_provider_commands() {
            let settings = if name == "codex" { UNTRACKED } else { SETTINGS };
            let _ = write!(
                shipped,
                r#"{{"name":"{name}","built_in":true,"settings":{settings},
                "shipped":{SETTINGS},
                "usage":{{"is_default":false,"projects":[],"agents":[],"tabs":[]}}}},"#
            );
        }
        format!(
            r#"{{"default_provider":"mine","version":"v1","providers":[{shipped}
            {{"name":"mine","built_in":false,"settings":{SETTINGS},"shipped":null,
              "usage":{{"is_default":true,"projects":[{{"id":"p1","name":"web"}}],
                "agents":[{{"id":"a1","name":"feat","running":true}}],
                "tabs":[{{"id":"t1","session_id":"a2","agent_name":"fix","running":false}}]}}}}
            ],"clis":[]}}"#
        )
    }

    /// A running dux on this machine that lists [`listed`] and answers a save with `saved`.
    fn running(
        dir: &std::path::Path,
        saved: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
    ) -> (FakeDux, crate::lockfile::SingleInstanceLock, Client) {
        let socket = dir.join("dux.sock");
        let list = listed();
        let fake = FakeDux::unix(&socket, move |seen| {
            match (seen.method.as_str(), seen.path.as_str()) {
                ("GET", "/api/v1/build") => {
                    Reply::json(200, r#"{"version":"v1","process":"p","api":1}"#)
                }
                ("GET", PROVIDERS_PATH) => Reply::json(200, &list),
                ("PUT", _) => saved(seen),
                ("GET", path) if path.starts_with("/api/v1/operations/") => saved(seen),
                _ => Reply::json(404, "{}"),
            }
        });
        let lock_path = dir.join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client =
            crate::client::connect::connect(&crate::client::connect::Target::Local, &lock_path)
                .unwrap();
        (fake, lock, client)
    }

    /// A wait long enough for any answer here.
    const WAIT: std::time::Duration = std::time::Duration::from_secs(10);

    /// A save still being written, answered by the record itself, which `op-7`
    /// reads `state` from when asked.
    fn still_writing_then(state: &'static str, message: &'static str) -> impl Fn(&Seen) -> Reply {
        move |seen| {
            if seen.method == "PUT" {
                return Reply::with_headers(
                    202,
                    &[
                        (crate::client::stated::OPERATION_HEADER, "op-7".to_string()),
                        ("location", "/api/v1/operations/op-7".to_string()),
                    ],
                    r#"{"id":"op-7","kind":"config.write","state":"running","message":"dux is still writing the provider settings to config.toml, because the disk is slow or another program or an earlier write holds the file; it says here when the write ends.","created":[],"removed":[],"parts":[]}"#,
                );
            }
            Reply::json(
                200,
                &format!(
                    r#"{{"id":"op-7","kind":"config.write","state":"{state}","message":"{message}","created":[],"removed":[],"parts":[]}}"#
                ),
            )
        }
    }

    /// A provider save still being written is waited for: it prints how the write
    /// ended and exits by it, never with a sentence promising a later message.
    #[test]
    fn a_save_still_being_written_waits_for_how_the_write_ended() {
        let landed = "dux finished writing the provider settings to config.toml and is \
                      reloading it, so the change is in use now.";
        let failed = "dux could not write the provider settings to config.toml: denied. \
                      Nothing changed; make the change again once the file can be written.";
        for (state, message, wait, exit) in [
            ("succeeded", landed, WAIT, None),
            ("failed", failed, WAIT, Some(Exit::Failed)),
            (
                "running",
                "",
                std::time::Duration::from_millis(600),
                Some(Exit::Unknown),
            ),
        ] {
            let dir = private_dir();
            let (_fake, _lock, client) = running(dir.path(), still_writing_then(state, message));
            let planned = planned(
                &client,
                &Change::SetDefault {
                    name: "claude".into(),
                },
            )
            .unwrap();
            let answer = send(&client, &planned, IfAttached::Refuse, wait);
            match (answer, exit) {
                (Ok(printed), None) => assert_eq!(printed, format!("{landed}\n")),
                (Err(error), Some(exit)) => {
                    assert_eq!(error.exit, exit, "{}", error.message);
                    assert!(!error.message.contains("says here"), "{}", error.message);
                    if state == "failed" {
                        assert_eq!(error.message, failed);
                    }
                }
                (other, _) => panic!("{state}: {other:?}"),
            }
        }
    }

    /// A save refused because an earlier one is still being written is a refusal.
    #[test]
    fn a_save_refused_while_one_is_still_being_written_is_a_refusal() {
        let dir = private_dir();
        let (_fake, _lock, client) = running(dir.path(), |_| {
            Reply::with_headers(
                409,
                &[(crate::answer::REASON_HEADER, "in-the-way".to_string())],
                "Another change is still running here: an earlier change to the same thing is \
                 still being written to config.toml (operation op-7), so dux did not make this \
                 one. Try again once dux says that write has ended.",
            )
        });
        let planned = planned(
            &client,
            &Change::SetDefault {
                name: "claude".into(),
            },
        )
        .unwrap();
        let refused = send(&client, &planned, IfAttached::Refuse, WAIT).unwrap_err();
        assert_eq!(refused.exit, Exit::Refused, "{}", refused.message);
        assert!(refused.message.contains("still being written"));
    }

    /// One answer a provider save can get, and what the command line must make
    /// of it.
    struct SaveAnswer {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: &'static str,
        exit: Exit,
        sentence: &'static str,
    }

    /// Every answer a provider save can get, each with the exit code and the
    /// sentence it must produce.
    fn provider_save_answers() -> Vec<SaveAnswer> {
        use crate::answer::{REASON_HEADER, SUBJECT_HEADER};
        use crate::client::stated::OPERATION_HEADER;
        vec![
            SaveAnswer {
                status: 500,
                headers: vec![
                    (REASON_HEADER, "half-saved".to_string()),
                    (OPERATION_HEADER, "op-3".to_string()),
                ],
                body: r#"{"error":"half-saved","message":"Saved the provider list to config.toml, but the session database could not take it. It holds until dux restarts."}"#,
                exit: Exit::Failed,
                sentence: "Saved the provider list to config.toml, but the session database could not take it. It holds until dux restarts.",
            },
            SaveAnswer {
                status: 500,
                headers: vec![(REASON_HEADER, "failed".to_string())],
                body: r#"{"error":"failed","message":"Could not write the provider settings to config.toml."}"#,
                exit: Exit::Failed,
                sentence: "Could not write the provider settings to config.toml.",
            },
            SaveAnswer {
                status: 409,
                headers: vec![
                    (REASON_HEADER, "in-the-way".to_string()),
                    (OPERATION_HEADER, "op-2".to_string()),
                ],
                body: r#"{"error":"in-the-way","message":"An earlier write holds config.toml."}"#,
                exit: Exit::Refused,
                sentence: "An earlier write holds config.toml.",
            },
            SaveAnswer {
                status: 409,
                headers: vec![
                    (REASON_HEADER, "changed".to_string()),
                    (SUBJECT_HEADER, "set".to_string()),
                ],
                body: r#"{"error":"changed","message":"The provider list changed while you were editing it."}"#,
                exit: Exit::Refused,
                sentence: "The provider list changed after this command read it, so nothing was saved.\nRun the command again to make the change on the list as it is now.",
            },
            SaveAnswer {
                status: 423,
                headers: vec![(REASON_HEADER, "driven".to_string())],
                body: "Another device is driving this workspace.",
                exit: Exit::Refused,
                sentence: "Another device is driving this workspace.\nThe command line cannot take over. Add --dangerously-ignore-connected to make the change anyway.",
            },
            SaveAnswer {
                status: 422,
                headers: vec![(REASON_HEADER, "refused".to_string())],
                body: r#"{"error":"refused","message":"A custom provider cannot take a built-in provider's name."}"#,
                exit: Exit::Failed,
                sentence: "A custom provider cannot take a built-in provider's name.",
            },
            SaveAnswer {
                status: 400,
                headers: vec![(REASON_HEADER, "invalid".to_string())],
                body: r#"{"error":"invalid","message":"A provider name cannot be empty."}"#,
                exit: Exit::Failed,
                sentence: "A provider name cannot be empty.",
            },
            SaveAnswer {
                status: 503,
                headers: vec![(REASON_HEADER, "not-sent".to_string())],
                body: r#"{"error":"not-sent","message":"Gone."}"#,
                exit: Exit::NotRunning,
                sentence: "This machine's dux could not hand the request to its engine, so nothing was changed.\nRestart it, then try again.",
            },
            SaveAnswer {
                status: 503,
                headers: vec![(REASON_HEADER, "no-answer".to_string())],
                body: r#"{"error":"no-answer","message":"Gone."}"#,
                exit: Exit::Unknown,
                sentence: "This machine's dux stopped answering before it said whether the change was made, so it may or may not have been.\nCheck what is set now before running the command again.",
            },
        ]
    }

    /// Every answer a provider save can get is read by its reason: a half-saved
    /// or failed write is a failure, a busy or driven save is refused, a list
    /// that changed underneath is the stale refusal, and a request dux never
    /// took or never answered is said by what it stated.
    #[test]
    fn every_provider_save_answer_is_read_by_its_reason() {
        for SaveAnswer {
            status,
            headers,
            body,
            exit,
            sentence,
        } in provider_save_answers()
        {
            let described = format!("{status} {headers:?} {body}");
            let dir = private_dir();
            let (_fake, _lock, client) = running(dir.path(), move |_| {
                Reply::with_headers(status, &headers, body)
            });
            let planned = planned(
                &client,
                &Change::SetDefault {
                    name: "claude".into(),
                },
            )
            .unwrap();
            let failed = send(&client, &planned, IfAttached::Refuse, WAIT)
                .expect_err("every answer here is a failure or refusal");
            assert_eq!(
                (failed.exit, failed.message.as_str()),
                (exit, sentence),
                "{described}"
            );
        }
    }

    /// The stale refusal is read from the reason, not from the JSON body: a body
    /// that says `changed` under another reason is that reason's answer.
    #[test]
    fn a_stale_provider_list_is_decided_by_the_reason_not_the_body() {
        let dir = private_dir();
        let (_fake, _lock, client) = running(dir.path(), |_| {
            Reply::with_headers(
                409,
                &[(crate::answer::REASON_HEADER, "in-the-way".to_string())],
                r#"{"error":"changed","message":"Another write holds it."}"#,
            )
        });
        let planned = planned(
            &client,
            &Change::SetDefault {
                name: "claude".into(),
            },
        )
        .unwrap();
        let refused = send(&client, &planned, IfAttached::Refuse, WAIT).unwrap_err();
        assert_eq!(refused.exit, Exit::Refused);
        assert_eq!(refused.message, "Another write holds it.");
    }

    fn planned(client: &Client, change: &Change) -> Result<Planned, CliError> {
        let place = Place::Dux(client);
        plan(&read(place)?, change, place)
    }

    fn saves(fake: &FakeDux) -> Vec<Seen> {
        fake.seen()
            .into_iter()
            .filter(|seen| seen.method == "PUT")
            .collect()
    }

    #[test]
    fn a_removal_names_every_use_and_saves_the_rest_with_the_version_read() {
        let dir = private_dir();
        let (fake, _lock, client) = running(dir.path(), |_| {
            Reply::json(
                200,
                r#"{"version":"v2","message":"Removed mine and moved it all."}"#,
            )
        });
        let removal = Change::Remove {
            name: "mine".into(),
            new_default: Some("claude".into()),
        };
        let planned = planned(&client, &removal).unwrap();
        assert_eq!(
            planned.question,
            "Remove provider mine, making claude the default for new agents, and move project \
             web, agent feat (running) and a tab on agent fix to claude; running ones keep mine \
             until they restart"
        );
        assert_eq!(
            send(&client, &planned, IfAttached::Refuse, WAIT).unwrap(),
            "Removed mine and moved it all.\n"
        );
        let saved = saves(&fake);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].path, PROVIDERS_PATH);
        let body: serde_json::Value = serde_json::from_str(&saved[0].body).unwrap();
        assert_eq!(body["version"], "v1");
        assert_eq!(body["default_provider"], "claude");
        let names: Vec<&str> = body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            ["claude", "codex", "opencode", "copilot", "grok", "agy"]
        );
    }

    #[test]
    fn an_edit_turns_status_off_for_its_provider_alone() {
        use serde_json::json;
        let dir = private_dir();
        let (fake, _lock, client) = running(dir.path(), |_| {
            Reply::json(200, r#"{"version":"v2","message":"Changed mine."}"#)
        });
        let edit = Change::Edit {
            name: "mine".into(),
            settings: Settings {
                track_status: Some(false),
                ..Default::default()
            },
            restore_shipped: false,
        };
        let planned = planned(&client, &edit).unwrap();
        send(&client, &planned, IfAttached::Refuse, WAIT).unwrap();
        let body: serde_json::Value = serde_json::from_str(&saves(&fake)[0].body).unwrap();
        let sent = |name: &str| {
            let entry = body["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap();
            (
                entry["settings"]["track_conversations"].clone(),
                entry["settings"]["track_status"].clone(),
            )
        };
        assert_eq!(sent("mine"), (json!(true), json!(false)));
        assert_eq!(
            sent("codex"),
            (json!(false), json!(false)),
            "a provider the edit does not name keeps what it had"
        );
        assert_eq!(sent("claude"), (json!(true), json!(true)));
    }

    #[test]
    fn a_rename_moves_its_uses_and_says_so() {
        let dir = private_dir();
        let (fake, _lock, client) = running(dir.path(), |_| {
            Reply::json(200, r#"{"message":"Renamed mine to yours."}"#)
        });
        let rename = Change::Rename {
            from: "mine".into(),
            to: "yours".into(),
        };
        let planned = planned(&client, &rename).unwrap();
        assert_eq!(
            planned.question,
            "Rename provider mine to yours, moving the default for new agents, project web, \
             agent feat (running) and a tab on agent fix to yours with it"
        );
        send(&client, &planned, IfAttached::GoAhead, WAIT).unwrap();
        let saved = saves(&fake);
        assert_eq!(saved[0].path, "/api/v1/providers?force_connected=true");
        let body: serde_json::Value = serde_json::from_str(&saved[0].body).unwrap();
        assert_eq!(body["providers"][6]["name"], "yours");
        assert_eq!(body["providers"][6]["renamed_from"], "mine");
        assert_eq!(body["default_provider"], serde_json::Value::Null);
    }

    #[test]
    fn a_change_the_set_cannot_take_is_refused_before_anything_is_saved() {
        let dir = private_dir();
        let (fake, _lock, client) = running(dir.path(), |_| Reply::json(200, "{}"));
        for (change, exit, said) in [
            (
                Change::Remove {
                    name: "mine".into(),
                    new_default: None,
                },
                Exit::Usage,
                "--default",
            ),
            (
                Change::Edit {
                    name: "nope".into(),
                    settings: Settings::default(),
                    restore_shipped: false,
                },
                Exit::Failed,
                "No provider is named nope",
            ),
            (
                Change::Add {
                    name: "mine".into(),
                    settings: Settings::default(),
                },
                Exit::Failed,
                "already exists",
            ),
            (
                Change::Rename {
                    from: "mine".into(),
                    to: "claude".into(),
                },
                Exit::Failed,
                "already exists",
            ),
            (
                Change::Edit {
                    name: "mine".into(),
                    settings: Settings::default(),
                    restore_shipped: true,
                },
                Exit::Failed,
                "no shipped values",
            ),
            (
                Change::Rename {
                    from: "claude".into(),
                    to: "mine2".into(),
                },
                Exit::Failed,
                "Built-in provider \"claude\" cannot be renamed. Keep its name as \"claude\" and \
                 edit its settings instead.",
            ),
            (
                Change::Remove {
                    name: "claude".into(),
                    new_default: None,
                },
                Exit::Failed,
                "Built-in provider \"claude\" cannot be removed. Keep \"claude\" in the list; you \
                 can edit its settings or put back its shipped values.",
            ),
            (
                Change::SetDefault {
                    name: "nope".into(),
                },
                Exit::Failed,
                "Default provider \"nope\" is not in the saved provider list. Choose an existing \
                 provider as the default for new agents and try again.",
            ),
            (
                Change::Edit {
                    name: "mine".into(),
                    settings: Settings {
                        command: Some(" ".into()),
                        ..Settings::default()
                    },
                    restore_shipped: false,
                },
                Exit::Failed,
                "Provider \"mine\" has no command. Enter the program to run for it and try again.",
            ),
        ] {
            let refused = planned(&client, &change).unwrap_err();
            assert_eq!(refused.exit, exit, "{change:?}");
            assert!(refused.message.contains(said), "{}", refused.message);
        }
        assert!(saves(&fake).is_empty());
    }

    /// `config.toml` in a folder of its own, with this machine's dux stopped.
    fn stopped_with(body: &str) -> (crate::test_scratch::ScratchDir, crate::config::DuxPaths) {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = tmp.path();
        let paths = crate::config::DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        std::fs::write(&paths.config_path, body).unwrap();
        (tmp, paths)
    }

    #[test]
    fn removing_a_built_in_default_says_it_cannot_be_removed() {
        let body = "[defaults]\nprovider = \"claude\"\n";
        let (_tmp, paths) = stopped_with(body);
        let stopped = StoppedDux::hold(&paths).unwrap();
        let place = Place::File(&stopped);
        let refused = plan(
            &read(place).unwrap(),
            &Change::Remove {
                name: "claude".into(),
                new_default: None,
            },
            place,
        )
        .unwrap_err();
        assert_eq!(refused.exit, Exit::Failed, "{}", refused.message);
        assert!(
            refused
                .message
                .starts_with("Built-in provider \"claude\" cannot be removed."),
            "{}",
            refused.message
        );
        assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), body);
    }

    #[test]
    fn a_change_to_one_provider_leaves_every_other_section_of_the_file_as_it_was() {
        let body = "# mine\n[providers.other]\n# padded by hand\ncommand = \" other-cli \"\n\
                    install_hint = \" see the wiki \"\nweb_dragdrop_paste = \"bogus\" # typo\n\n\
                    [providers.mine]\ncommand = \"my-cli\"\n";
        let (_tmp, paths) = stopped_with(body);
        let stopped = StoppedDux::hold(&paths).unwrap();
        let place = Place::File(&stopped);
        let edit = Change::Edit {
            name: "mine".into(),
            settings: Settings {
                command: Some("new-cli".into()),
                ..Settings::default()
            },
            restore_shipped: false,
        };
        let planned = plan(&read(place).unwrap(), &edit, place).unwrap();
        write(&stopped, &planned).unwrap();
        assert_eq!(
            std::fs::read_to_string(&paths.config_path).unwrap(),
            body.replace("\"my-cli\"", "\"new-cli\"")
        );
    }

    #[test]
    fn an_edit_naming_the_value_a_file_entry_lists_as_writes_it() {
        let body = "[providers.other]\ncommand = \"other-cli\"\n\
                    install_hint = \" see the wiki \"\nweb_dragdrop_paste = \"bogus\"\n";
        let (_tmp, paths) = stopped_with(body);
        let stopped = StoppedDux::hold(&paths).unwrap();
        let place = Place::File(&stopped);
        let edit = Change::Edit {
            name: "other".into(),
            settings: Settings {
                install_hint: Some(Some("see the wiki".into())),
                file_drop_paste: Some("bare".into()),
                ..Settings::default()
            },
            restore_shipped: false,
        };
        let planned = plan(&read(place).unwrap(), &edit, place).unwrap();
        let said = write(&stopped, &planned).unwrap();
        assert!(said.contains("Saved in"), "{said}");
        let written = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(!written.contains("bogus"), "{written}");
        assert!(!written.contains("\" see the wiki \""), "{written}");
    }

    #[test]
    fn a_save_says_the_dux_s_refusal_or_that_its_outcome_is_unknown() {
        let changed = r#"{"error":"changed","message":"The provider list changed after this dialog read it, so nothing was saved. Reload to see the change, then make your edit again."}"#;
        for (reply, exit, said) in [
            (
                Reply::with_headers(
                    409,
                    &[
                        (crate::answer::REASON_HEADER, "changed".to_string()),
                        (crate::answer::SUBJECT_HEADER, "set".to_string()),
                    ],
                    changed,
                ),
                Exit::Refused,
                "The provider list changed after this command read it, so nothing was saved.\n\
                 Run the command again to make the change on the list as it is now.",
            ),
            (
                Reply::with_headers(
                    409,
                    &[(crate::answer::REASON_HEADER, "in-the-way".to_string())],
                    "dux is in the middle of another change.",
                ),
                Exit::Refused,
                "dux is in the middle of another change.",
            ),
            (
                Reply::with_headers(
                    423,
                    &[(crate::answer::REASON_HEADER, "driven".to_string())],
                    "Another device is driving agent feat.",
                ),
                Exit::Refused,
                "Another device is driving agent feat.\nThe command line cannot take over.",
            ),
            (
                Reply::with_headers(
                    400,
                    &[(crate::answer::REASON_HEADER, "invalid".to_string())],
                    "Provider \"mine\" has no command.",
                ),
                Exit::Failed,
                "Provider \"mine\" has no command.",
            ),
            (
                Reply::with_headers(
                    503,
                    &[(crate::answer::REASON_HEADER, "no-answer".to_string())],
                    "engine reply dropped",
                ),
                Exit::Unknown,
                "may or may not have been",
            ),
            (
                Reply::with_headers(500, &[], "Could not save provider settings."),
                Exit::Unknown,
                "whether the change was made is unknown",
            ),
            (
                Reply::json(200, "not json"),
                Exit::Unknown,
                "whether it was saved is unknown",
            ),
            (
                Reply::with_headers(201, &[], "{}"),
                Exit::Unknown,
                "whether it was made is unknown",
            ),
            (
                Reply::with_headers(204, &[], ""),
                Exit::Unknown,
                "whether it was made is unknown",
            ),
        ] {
            let dir = private_dir();
            let reply = std::sync::Mutex::new(Some(reply));
            let (_fake, _lock, client) = running(dir.path(), move |_| {
                reply.lock().unwrap().take().expect("one save")
            });
            let planned = planned(
                &client,
                &Change::SetDefault {
                    name: "claude".into(),
                },
            )
            .unwrap();
            let refused = send(&client, &planned, IfAttached::Refuse, WAIT).unwrap_err();
            assert_eq!(refused.exit, exit, "{}", refused.message);
            assert!(refused.message.contains(said), "{}", refused.message);
            assert!(!refused.message.contains("dialog"), "{}", refused.message);
        }
    }
}
