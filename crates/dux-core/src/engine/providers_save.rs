//! Whole-set save for `[providers.*]` and `[defaults] provider`: validation,
//! version check, config persistence, SQLite rewrite, and memory adoption.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use indexmap::IndexMap;

use crate::answer::Refused;
use crate::config::{
    Config, ProviderCommandConfig, WebDragDropPaste, default_provider_commands,
    is_built_in_provider, is_valid_provider_name, shipped_provider_config,
};
use crate::ids::{TabId, TabIdRef};
use crate::model::ProviderKind;
use crate::status_text::StatusText;
use crate::wire::{
    BusyRefusal, PersistenceError, StaleSet, WireProviderEntry, WireProviderSettings, WireStatus,
    providers_version,
};

use super::Engine;
use crate::config_queue::{EagerSaveError, PendingConfigSave};
use crate::known_cli::KnownCli;

const MAX_NAMED_IN_SUMMARY: usize = 3;

/// The refusal of a save that removes or renames a provider while dux is in the
/// middle of a change to an agent, a tab or a project.
pub(crate) const PROVIDER_SAVE_BUSY: &str = "dux is in the middle of another change to an agent, a \
     tab or a project, so the provider settings were not saved. Nothing was lost: save again in a \
     moment.";

/// The refusal of a save while the configuration reloads.
const PROVIDER_SAVE_RELOADING: &str = "Configuration is reloading right now, so providers were \
     not saved. Wait for the reload to finish and try again.";

fn build_provider_config(
    name: &str,
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
) -> anyhow::Result<ProviderCommandConfig> {
    let command = settings.command.trim();
    if command.is_empty() {
        anyhow::bail!(Refused::status(crate::status_text![
            "Provider ",
            q(name),
            " has no command. Enter the program to run for it and try again."
        ]));
    }

    let paste = match settings
        .web_dragdrop_paste
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => WebDragDropPaste::Bare,
        Some(raw) => WebDragDropPaste::parse(raw).ok_or_else(|| {
            Refused::status(crate::status_text![
                "Provider ",
                q(name),
                " has an unknown file-drop paste format ",
                q(raw),
                ". Choose bare, single_quoted, double_quoted, or backslash_escaped."
            ])
        })?,
    };

    let shipped = shipped_provider_config(name);

    let resume_args = if let Some(prev) = existing
        && prev.resume_args.as_deref().unwrap_or(&[]) == settings.resume_args.as_slice()
    {
        prev.resume_args.clone()
    } else if !settings.resume_args.is_empty() {
        Some(settings.resume_args.clone())
    } else if shipped
        .as_ref()
        .and_then(|s| s.resume_args.as_ref())
        .is_some_and(|args| !args.is_empty())
    {
        // Keep an explicit empty list so `ensure_defaults` does not refill the
        // shipped resume flags on reload.
        Some(Vec::new())
    } else {
        None
    };

    if i64::try_from(settings.resume_wait_timeout_ms).is_err() {
        anyhow::bail!(Refused::status(crate::status_text![
            "Provider ",
            q(name),
            format!(
                " has a resume wait timeout of {} ms, which is too large to save in \
                 config.toml. Choose a timeout of at most {} ms and try again.",
                settings.resume_wait_timeout_ms,
                i64::MAX
            )
        ]));
    }

    let resume_wait_timeout_ms = if let Some(prev) = existing
        && prev.resume_wait_timeout_ms.unwrap_or(0) == settings.resume_wait_timeout_ms
    {
        prev.resume_wait_timeout_ms
    } else if settings.resume_wait_timeout_ms > 0 {
        Some(settings.resume_wait_timeout_ms)
    } else if shipped
        .as_ref()
        .and_then(|s| s.resume_wait_timeout_ms)
        .is_some_and(|ms| ms > 0)
    {
        // Keep an explicit 0 so `ensure_defaults` does not refill the shipped
        // timeout on reload.
        Some(0)
    } else {
        None
    };

    // A value in the file dux cannot read is shown as bare; saving bare
    // replaces it rather than keeping the unreadable text.
    let web_dragdrop_paste = if let Some(prev) = existing
        && prev
            .web_dragdrop_paste
            .as_deref()
            .is_none_or(|raw| WebDragDropPaste::parse(raw).is_some())
        && prev.resolved_web_dragdrop_paste() == paste
    {
        prev.web_dragdrop_paste.clone()
    } else if shipped.is_some() {
        Some(paste.as_str().to_string())
    } else if paste == WebDragDropPaste::Bare {
        None
    } else {
        Some(paste.as_str().to_string())
    };

    Ok(ProviderCommandConfig {
        command: command.to_string(),
        args: settings.args.clone(),
        resume_args,
        resume_wait_timeout_ms,
        install_hint: saved_install_hint(settings),
        forward_scroll: settings.forward_scroll,
        web_dragdrop_paste,
        cli: saved_cli(name, settings, existing)?,
        track_conversations: saved_tracking(settings, existing, shipped.as_ref()),
        track_status: saved_status_tracking(settings, existing, shipped.as_ref()),
        approval_hook: saved_approval_hook(settings, existing, shipped.as_ref()),
    })
}

/// The `cli` a save writes: a CLI dux knows, none for a blank value, or the value
/// the file already holds, which stays as it is even when dux does not know it.
fn saved_cli(
    name: &str,
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
) -> anyhow::Result<Option<String>> {
    let Some(raw) = settings
        .cli
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    if existing.and_then(ProviderCommandConfig::cli_setting) == Some(raw) {
        return Ok(Some(raw.to_string()));
    }
    let known = KnownCli::by_name(raw).ok_or_else(|| {
        let names: Vec<&str> = KnownCli::ALL.iter().map(|cli| cli.as_str()).collect();
        let (last, choices) = names.split_last().expect("dux knows at least one CLI");
        Refused::status(crate::status_text![
            "Provider ",
            q(name),
            " names a CLI dux does not know, ",
            q(raw),
            format!(
                ". Choose {} or {last}, or leave it empty.",
                choices.join(", ")
            )
        ])
    })?;
    Ok(Some(known.as_str().to_string()))
}

/// The `track_conversations` a save writes.
fn saved_tracking(
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
    shipped: Option<&ProviderCommandConfig>,
) -> Option<bool> {
    saved_flag(
        settings,
        existing,
        shipped,
        |settings| settings.track_conversations,
        |config| config.track_conversations,
    )
}

/// The `track_status` a save writes.
fn saved_status_tracking(
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
    shipped: Option<&ProviderCommandConfig>,
) -> Option<bool> {
    saved_flag(
        settings,
        existing,
        shipped,
        |settings| settings.track_status,
        |config| config.track_status,
    )
}

/// What a save writes for a flag that is true when absent, `wanted` and `in_file` reading it
/// from the settings sent and from a config block: an unchanged value keeps the file as it
/// was; a shipped provider carries the value written out, another only false.
fn saved_flag(
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
    shipped: Option<&ProviderCommandConfig>,
    wanted: fn(&WireProviderSettings) -> bool,
    in_file: fn(&ProviderCommandConfig) -> Option<bool>,
) -> Option<bool> {
    let wanted = wanted(settings);
    if let Some(prev) = existing
        && in_file(prev).unwrap_or(true) == wanted
    {
        in_file(prev)
    } else if shipped.is_some() || !wanted {
        Some(wanted)
    } else {
        None
    }
}

/// The install hint a save writes: none for a blank one.
fn saved_install_hint(settings: &WireProviderSettings) -> Option<String> {
    settings
        .install_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The `approval_hook` a save writes: an unchanged value keeps the file as it was; the shipped
/// Codex block carries the value written out, another provider only false (absent means true).
fn saved_approval_hook(
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
    shipped: Option<&ProviderCommandConfig>,
) -> Option<bool> {
    if let Some(prev) = existing
        && prev.approves_hook() == settings.approval_hook
    {
        prev.approval_hook
    } else if shipped.is_some_and(|shipped| shipped.approval_hook.is_some())
        || !settings.approval_hook
    {
        Some(settings.approval_hook)
    } else {
        None
    }
}

fn join_status_parts(parts: Vec<StatusText>) -> StatusText {
    let mut out = StatusText::new();
    let len = parts.len();
    for (idx, part) in parts.into_iter().enumerate() {
        if idx > 0 {
            if len == 2 {
                out.push(" and ");
            } else if idx + 1 == len {
                out.push(", and ");
            } else {
                out.push(", ");
            }
        }
        out.push(part);
    }
    out
}

fn join_provider_chips(names: &[String]) -> StatusText {
    join_status_parts(
        names
            .iter()
            .map(|name| crate::status_text![n(name.as_str())])
            .collect(),
    )
}

fn format_named_group(singular: &str, plural: &str, names: &[String]) -> StatusText {
    let count = names.len();
    if count == 1 {
        return crate::status_text![format!("1 {singular} "), q(names[0].as_str())];
    }
    let shown = count.min(MAX_NAMED_IN_SUMMARY);
    let mut listed = StatusText::new();
    for (idx, name) in names.iter().take(shown).enumerate() {
        if idx > 0 {
            listed.push(", ");
        }
        listed.push(crate::status_text![q(name.as_str())]);
    }
    if count > shown {
        listed.push(format!(" and {} more", count - shown));
    }
    crate::status_text![format!("{count} {plural} ("), listed, ")"]
}

struct DeleteMoveSummary {
    moved_default: bool,
    moved_projects: Vec<String>,
    moved_agents: Vec<String>,
    moved_tabs: usize,
    running_moved: usize,
}

impl DeleteMoveSummary {
    fn any_moved(&self) -> bool {
        self.moved_default
            || !self.moved_projects.is_empty()
            || !self.moved_agents.is_empty()
            || self.moved_tabs > 0
    }
}

fn rename_status_message(renames: &[(String, String)]) -> StatusText {
    let pairs: Vec<StatusText> = renames
        .iter()
        .map(|(old, new)| crate::status_text![n(old.as_str()), " to ", n(new.as_str())])
        .collect();
    crate::status_text!["Renamed ", join_status_parts(pairs), "."]
}

fn delete_status_message(
    deleted: &[String],
    target: &str,
    summary: &DeleteMoveSummary,
) -> StatusText {
    let removed_chips = join_provider_chips(deleted);
    if !summary.any_moved() {
        return crate::status_text!["Saved provider settings and removed ", removed_chips, "."];
    }
    let mut parts: Vec<StatusText> = Vec::new();
    if summary.moved_default {
        parts.push("the default for new agents".into());
    }
    if !summary.moved_projects.is_empty() {
        parts.push(format_named_group(
            "project",
            "projects",
            &summary.moved_projects,
        ));
    }
    if !summary.moved_agents.is_empty() {
        parts.push(format_named_group("agent", "agents", &summary.moved_agents));
    }
    if summary.moved_tabs > 0 {
        let label = if summary.moved_tabs == 1 {
            "1 tab".to_string()
        } else {
            format!("{} tabs", summary.moved_tabs)
        };
        parts.push(label.into());
    }
    let mut sentence = crate::status_text![
        "Removed ",
        removed_chips,
        " and moved ",
        join_status_parts(parts),
        " to ",
        n(target),
        "."
    ];
    if summary.running_moved > 0 {
        sentence.push(" Running tabs keep their current provider until restarted.");
    }
    sentence
}

/// Existing non-built-in providers deleted or renamed by a whole-set save.
pub(crate) struct ProviderSaveChanges<'a> {
    pub(crate) deleted: Vec<&'a str>,
    pub(crate) renamed_sources: HashSet<&'a str>,
}

/// Which existing non-built-in providers a whole-set save deletes or renames:
/// a rename target or new entry is a new name, not a kept identity.
pub(crate) fn classify_provider_save_changes<'a>(
    existing: &'a IndexMap<String, ProviderCommandConfig>,
    entries: impl IntoIterator<Item = (&'a str, Option<&'a str>, bool)>,
) -> ProviderSaveChanges<'a> {
    let mut kept_names: HashSet<&'a str> = HashSet::new();
    let mut renamed_sources: HashSet<&'a str> = HashSet::new();
    for (name, old, is_new) in entries {
        match old.filter(|old| *old != name) {
            Some(old) => {
                if !is_built_in_provider(old) && existing.contains_key(old) {
                    renamed_sources.insert(old);
                }
            }
            None if is_new => {}
            None => {
                kept_names.insert(name);
            }
        }
    }
    let deleted: Vec<&'a str> = existing
        .keys()
        .map(String::as_str)
        .filter(|old| {
            !is_built_in_provider(old)
                && !renamed_sources.contains(old)
                && !kept_names.contains(old)
        })
        .collect();
    ProviderSaveChanges {
        deleted,
        renamed_sources,
    }
}

struct ValidatedEntries<'a> {
    new_names: HashSet<&'a str>,
    renamed_from_map: HashMap<&'a str, &'a str>,
    renames: Vec<(String, String)>,
}

fn validate_entries<'a>(
    entries: &'a [WireProviderEntry],
    existing: &IndexMap<String, ProviderCommandConfig>,
) -> anyhow::Result<ValidatedEntries<'a>> {
    let mut new_names: HashSet<&'a str> = HashSet::with_capacity(entries.len());
    let mut kept_names: HashSet<&'a str> = HashSet::with_capacity(entries.len());
    let mut renamed_from_map: HashMap<&'a str, &'a str> = HashMap::new();
    let mut renames: Vec<(String, String)> = Vec::new();

    for entry in entries {
        if entry.name.is_empty() {
            anyhow::bail!(
                "A provider name cannot be empty. Enter a name using ASCII letters, \
                 digits, hyphens, or underscores."
            );
        }
        if !is_valid_provider_name(&entry.name) {
            anyhow::bail!(Refused::status(crate::status_text![
                "Provider name ",
                q(&entry.name),
                " is not valid: use only ASCII letters, digits, hyphens, and underscores. \
                 Change the name and try again."
            ]));
        }
        if !new_names.insert(entry.name.as_str()) {
            anyhow::bail!(Refused::status(crate::status_text![
                "Provider name ",
                q(&entry.name),
                " appears more than once. Give each provider a distinct name and try again."
            ]));
        }
        if entry.is_new {
            if let Some(old) = entry.renamed_from.as_deref() {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Provider ",
                    q(&entry.name),
                    " is marked as new but also as renamed from ",
                    q(old),
                    ". Reload the provider list and try again."
                ]));
            }
            if is_built_in_provider(&entry.name) {
                anyhow::bail!(Refused::status(crate::status_text![
                    "A new provider cannot take the name of built-in provider ",
                    q(&entry.name),
                    ". Choose another name and try again."
                ]));
            }
        }
        if let Some(old) = entry
            .renamed_from
            .as_deref()
            .filter(|old| *old != entry.name.as_str())
        {
            if is_built_in_provider(old) {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Built-in provider ",
                    q(old),
                    " cannot be renamed. Keep its name as ",
                    q(old),
                    " and edit its settings instead."
                ]));
            }
            if is_built_in_provider(&entry.name) {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Provider ",
                    q(old),
                    " cannot be renamed to built-in provider ",
                    q(&entry.name),
                    ". Choose a name that is not one of dux's built-in providers and try again."
                ]));
            }
            if !existing.contains_key(old) {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Cannot rename provider ",
                    q(old),
                    " because it is not configured. Reload the provider list and try again."
                ]));
            }
            if renamed_from_map.insert(old, entry.name.as_str()).is_some() {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Provider ",
                    q(old),
                    " cannot be renamed more than once. Keep a single entry for ",
                    q(old),
                    " and try again."
                ]));
            }
            renames.push((old.to_string(), entry.name.clone()));
        } else if !entry.is_new {
            kept_names.insert(entry.name.as_str());
        }
    }

    keep_built_ins(&kept_names)?;

    Ok(ValidatedEntries {
        new_names,
        renamed_from_map,
        renames,
    })
}

/// Refuses a save that leaves out a built-in provider, which can be edited but not removed.
fn keep_built_ins(kept_names: &HashSet<&str>) -> anyhow::Result<()> {
    for (built_in, _) in default_provider_commands() {
        if !kept_names.contains(built_in) {
            anyhow::bail!(Refused::status(crate::status_text![
                "Built-in provider ",
                q(built_in),
                " cannot be removed. Keep ",
                q(built_in),
                " in the list; you can edit its settings or put back its shipped values."
            ]));
        }
    }
    Ok(())
}

fn resolve_next_default(
    requested: Option<String>,
    current_default: &str,
    new_names: &HashSet<&str>,
    renamed_from_map: &HashMap<&str, &str>,
    deleted_set: &HashSet<&str>,
) -> anyhow::Result<String> {
    match requested {
        Some(wanted) => {
            if wanted.trim().is_empty() {
                anyhow::bail!(
                    "The default provider for new agents cannot be empty. Pick one of \
                     the providers in this list and try again."
                );
            }
            if !new_names.contains(wanted.as_str()) {
                anyhow::bail!(Refused::status(crate::status_text![
                    "Default provider ",
                    q(&wanted),
                    " is not in the saved provider list. Choose an existing provider as the \
                     default for new agents and try again."
                ]));
            }
            Ok(wanted)
        }
        None => {
            if let Some(renamed_to) = renamed_from_map.get(current_default) {
                Ok((*renamed_to).to_string())
            } else if deleted_set.contains(current_default) {
                Err(DefaultRemoved(current_default.to_string()).into())
            } else {
                Ok(current_default.to_string())
            }
        }
    }
}

/// A save that removes the default for new agents, named here, without naming
/// the provider that takes its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefaultRemoved(pub(crate) String);

impl DefaultRemoved {
    /// The refusal, with the provider as a name.
    pub(crate) fn sentence(&self) -> StatusText {
        crate::status_text![
            "Provider ",
            q(&self.0),
            " is the default for new agents and cannot be removed without picking a new \
             default. Choose another provider as the default for new agents and try again."
        ]
    }
}

impl std::fmt::Display for DefaultRemoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.sentence().message())
    }
}

impl std::error::Error for DefaultRemoved {}

/// How the `config.toml` write of a provider save ended within the wait.
#[derive(Debug)]
enum ProviderSaveWritten {
    Saved,
    /// Still being written; the database was left as it was.
    StillWriting(PendingConfigSave),
    /// The commit failed and the write putting the file back is still running.
    PutBackStillWriting {
        pending: PendingConfigSave,
        /// Why committing the stored provider references failed.
        error: String,
        /// What came back without comments, when providers were removed.
        removed_note: &'static str,
    },
    /// The commit failed and the write putting the file back failed at once.
    PutBackFailed {
        /// Why committing the stored provider references failed.
        error: String,
        /// Why putting the provider settings back failed.
        restore_error: String,
    },
}

/// The sentence for a provider save whose database commit failed and whose
/// restoring write failed, whether it failed at once or late.
pub(super) fn put_back_failed_sentence(
    commit_error: &str,
    restore_error: &str,
    reload: &super::late_config_save::OwnReload,
) -> String {
    format!(
        "Could not save provider settings because committing stored provider references failed \
         ({commit_error}), and putting the provider settings in config.toml back also failed \
         ({restore_error}). The provider settings this save wrote stay in config.toml, and {}; \
         check each agent's provider before starting it again.",
        super::late_config_save::reload_clause(reload)
    )
}

/// What a test runs in place of a provider save's commit, which then fails.
#[cfg(any(test, feature = "test-support"))]
pub(crate) struct CommitFault(Box<dyn FnOnce() + Send>);

#[cfg(any(test, feature = "test-support"))]
impl std::fmt::Debug for CommitFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommitFault")
    }
}

/// A provider save whose `config.toml` write outlasted the wait, adopted when it lands.
#[derive(Debug)]
pub struct LateProviderSave {
    plan: ProviderSavePlan,
    updated_at: DateTime<Utc>,
}

#[derive(Debug)]
struct ProviderSavePlan {
    candidate: Config,
    next_default: String,
    current_default: String,
    deleted: Vec<String>,
    renames: Vec<(String, String)>,
    provider_replacements: HashMap<String, String>,
    started_renames: HashMap<String, String>,
}

fn build_provider_save_plan(
    config: &Config,
    entries: &[WireProviderEntry],
    default_provider: Option<String>,
) -> anyhow::Result<ProviderSavePlan> {
    let validated = validate_entries(entries, &config.providers.commands)?;
    let deleted: Vec<String> = classify_provider_save_changes(
        &config.providers.commands,
        entries.iter().map(|entry| {
            (
                entry.name.as_str(),
                entry.renamed_from.as_deref(),
                entry.is_new,
            )
        }),
    )
    .deleted
    .into_iter()
    .map(str::to_string)
    .collect();
    let deleted_set: HashSet<&str> = deleted.iter().map(String::as_str).collect();
    let current_default = config.default_provider().as_str().to_string();
    let next_default = resolve_next_default(
        default_provider,
        &current_default,
        &validated.new_names,
        &validated.renamed_from_map,
        &deleted_set,
    )?;

    let mut new_commands = IndexMap::with_capacity(entries.len());
    for entry in entries {
        let source_name = entry
            .renamed_from
            .as_deref()
            .filter(|old| *old != entry.name.as_str())
            .or_else(|| {
                (!entry.is_new && !validated.renamed_from_map.contains_key(entry.name.as_str()))
                    .then_some(entry.name.as_str())
            });
        let existing = source_name.and_then(|name| config.providers.commands.get(name));
        let cfg = build_provider_config(&entry.name, &entry.settings, existing)?;
        new_commands.insert(entry.name.clone(), cfg);
    }

    let mut provider_replacements: HashMap<String, String> = HashMap::new();
    for old in &deleted {
        provider_replacements.insert(old.clone(), next_default.clone());
    }
    let mut started_renames: HashMap<String, String> = HashMap::new();
    for (old, new) in &validated.renames {
        provider_replacements.insert(old.clone(), new.clone());
        started_renames.insert(old.clone(), new.clone());
    }

    let mut candidate = config.clone();
    candidate.providers.commands = new_commands;
    candidate.defaults.provider.clone_from(&next_default);
    candidate.missing_default_provider.set(None);
    for project in &mut candidate.projects {
        if let Some(current) = project.default_provider.as_deref()
            && let Some(replacement) = provider_replacements.get(current)
        {
            project.default_provider = Some(replacement.clone());
        }
    }

    Ok(ProviderSavePlan {
        candidate,
        next_default,
        current_default,
        deleted,
        renames: validated.renames,
        provider_replacements,
        started_renames,
    })
}

/// Refuse a whole-set save of `entries` on the set `view` lists as a running dux's
/// save would refuse it, before anything is asked or sent.
pub(crate) fn check_provider_change(
    view: &crate::viewmodel::ProvidersView,
    entries: &[WireProviderEntry],
    default_provider: Option<String>,
) -> anyhow::Result<()> {
    // The save's refusals read only the names it holds and its default, never their settings.
    let mut config = Config::default();
    config.providers.commands = view
        .providers
        .iter()
        .map(|entry| (entry.name.clone(), ProviderCommandConfig::default()))
        .collect();
    config.defaults.provider.clone_from(&view.default_provider);
    build_provider_save_plan(&config, entries, default_provider).map(drop)
}

/// Whether `plan` would leave `config` as it is: nothing to write.
fn plan_changes_nothing(config: &Config, plan: &ProviderSavePlan) -> bool {
    let same_order = plan
        .candidate
        .providers
        .commands
        .keys()
        .eq(config.providers.commands.keys());
    plan.candidate == *config
        && same_order
        && plan.deleted.is_empty()
        && plan.renames.is_empty()
        && config.missing_default_provider.as_deref().is_none()
}

/// A whole-set save of the providers in `config.toml` while no dux runs.
pub(crate) struct FileProviderSave {
    /// The config to write, or `None` when the save changes nothing.
    pub(crate) candidate: Option<Config>,
    /// Each renamed provider, old name to new.
    pub(crate) renames: Vec<(String, String)>,
    /// What the save did, as a running dux says it.
    pub(crate) message: StatusText,
}

/// Put back, as the file has it, each provider `entries` keeps under its name with the
/// settings a listing of `config` shows, so a value the save would rewrite stays as written;
/// the `edited` provider is not put back, as its settings are the ones asked for.
fn keep_providers_sent_as_listed(
    config: &Config,
    entries: &[WireProviderEntry],
    edited: Option<&str>,
    candidate: &mut Config,
) {
    for entry in entries {
        let kept_name = !entry.is_new
            && edited != Some(entry.name.as_str())
            && entry
                .renamed_from
                .as_deref()
                .is_none_or(|old| old == entry.name);
        if !kept_name {
            continue;
        }
        let Some(existing) = config.providers.commands.get(&entry.name) else {
            continue;
        };
        let listed = WireProviderSettings::from(
            &crate::viewmodel::ProviderSettingsView::from_config(existing),
        );
        if listed == entry.settings
            && let Some(slot) = candidate.providers.commands.get_mut(&entry.name)
        {
            slot.clone_from(existing);
        }
    }
}

/// The save a running dux makes of `entries`, under the same rules and refusals, for a
/// `config` read from the file: only its projects are moved, as no agent or tab is known.
pub(crate) fn plan_file_provider_save(
    config: &Config,
    entries: &[WireProviderEntry],
    default_provider: Option<String>,
    edited: Option<&str>,
) -> anyhow::Result<FileProviderSave> {
    let mut plan = build_provider_save_plan(config, entries, default_provider)?;
    keep_providers_sent_as_listed(config, entries, edited, &mut plan.candidate);
    if plan_changes_nothing(config, &plan) {
        return Ok(FileProviderSave {
            candidate: None,
            renames: Vec::new(),
            message: "Provider settings unchanged.".into(),
        });
    }
    let deleted_set: HashSet<&str> = plan.deleted.iter().map(String::as_str).collect();
    let summary = DeleteMoveSummary {
        moved_default: deleted_set.contains(plan.current_default.as_str()),
        moved_projects: config
            .projects
            .iter()
            .filter(|project| {
                project
                    .default_provider
                    .as_deref()
                    .is_some_and(|provider| deleted_set.contains(provider))
            })
            .map(|project| {
                project.name.clone().unwrap_or_else(|| {
                    std::path::Path::new(&project.path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("project")
                        .to_string()
                })
            })
            .collect(),
        moved_agents: Vec::new(),
        moved_tabs: 0,
        running_moved: 0,
    };
    let message = match (!plan.renames.is_empty(), !plan.deleted.is_empty()) {
        (true, true) => crate::status_text![
            rename_status_message(&plan.renames),
            " ",
            delete_status_message(&plan.deleted, &plan.next_default, &summary)
        ],
        (true, false) => rename_status_message(&plan.renames),
        (false, true) => delete_status_message(&plan.deleted, &plan.next_default, &summary),
        (false, false) => "Saved provider settings.".into(),
    };
    Ok(FileProviderSave {
        candidate: Some(plan.candidate),
        renames: plan.renames,
        message,
    })
}

/// Whether an in-flight key marks work on an agent, a tab or a project. No
/// wildcard, so a new key does not compile until it is answered here.
fn in_flight_key_is_agent_work(key: &super::InFlightKey) -> bool {
    use super::InFlightKey;
    match key {
        InFlightKey::CreateAgent
        | InFlightKey::AgentLaunch(_)
        | InFlightKey::BranchRename(_)
        | InFlightKey::Pull(_)
        | InFlightKey::RecreateWorkingCopy(_)
        | InFlightKey::PrAttach(_)
        | InFlightKey::InitialCommit(_)
        | InFlightKey::Clone(_)
        | InFlightKey::CloneRepository(_)
        | InFlightKey::ProjectFolder { .. } => true,
        // Background pollers nobody asked for, sets that hold no agent, tab or
        // project, and the admission keys, which the registry already answers.
        InFlightKey::FolderRepoProbe(_)
        | InFlightKey::ResourceStats
        | InFlightKey::ProviderCommandCheck
        | InFlightKey::PrCheck(_)
        | InFlightKey::Terminal(_)
        | InFlightKey::MacroList
        | InFlightKey::GlobalEnv
        | InFlightKey::ProviderList
        | InFlightKey::Agent(_)
        | InFlightKey::Tab(_)
        | InFlightKey::Project(_)
        | InFlightKey::ProjectEntry(_)
        | InFlightKey::ConfigSetting(_) => false,
    }
}

impl Engine {
    /// A save that removes or renames a provider is refused while anything that
    /// changes an agent, a tab or a project is in flight.
    fn ensure_no_in_flight_provider_conflict(&self, plan: &ProviderSavePlan) -> anyhow::Result<()> {
        if plan.deleted.is_empty() && plan.renames.is_empty() {
            return Ok(());
        }
        if self.agent_work_in_flight() {
            return Err(BusyRefusal(PROVIDER_SAVE_BUSY.to_string()).into());
        }
        Ok(())
    }

    /// Whether any operation on an agent, a tab or a project is in flight,
    /// in whatever form: followed, keyed, waiting on a worker or on processes.
    fn agent_work_in_flight(&self) -> bool {
        self.operations.any_holds(|key| {
            matches!(
                key,
                super::InFlightKey::Agent(_)
                    | super::InFlightKey::Tab(_)
                    | super::InFlightKey::Project(_)
            )
        }) || self.in_flight.iter().any(in_flight_key_is_agent_work)
            || !self.pending_tab_restarts.is_empty()
            || self.project_writes_in_flight > 0
            || !self.pending_web_project_saves.is_empty()
            || !self.closing_sessions.is_empty()
            || !self.pending_deletions.is_empty()
            || !self.pending_detachments.is_empty()
            || !self.pending_group_removals.is_empty()
            || !self.pending_folder_removals.is_empty()
            || !self.removal_coordination.project_deletions.is_empty()
            || !self.removal_coordination.cascade_members.is_empty()
            || !self.removal_coordination.creating.is_empty()
            || !self.pending_create_ops.is_empty()
            || !self.pending_web_launch_ops.is_empty()
            || !self.pending_web_pr_lookup_ops.is_empty()
            || !self.pending_web_add_project_ops.is_empty()
            || !self.pending_web_checkout_ops.is_empty()
            || !self.pending_change_base_ops.is_empty()
            || !self.pending_pr_attach_ops.is_empty()
            || !self.pending_recreate_ops.is_empty()
            || !self.pending_delete_ops_web.is_empty()
            || !self.clones.pending.is_empty()
    }

    /// Reject active reload, stale version, or invalid provider payloads before
    /// row-driver checks run so stale or malformed saves never report 423 Locked.
    pub(crate) fn preflight_provider_save(
        &self,
        entries: &[WireProviderEntry],
        default_provider: Option<&str>,
        version: Option<&str>,
    ) -> anyhow::Result<()> {
        if self.reloading {
            return Err(BusyRefusal(PROVIDER_SAVE_RELOADING.to_string()).into());
        }
        self.check_admission(&Self::whole(super::InFlightKey::ProviderList))?;
        if version.is_some_and(|read| read != providers_version(&self.config)) {
            return Err(StaleSet::Providers.into());
        }
        let plan =
            build_provider_save_plan(&self.config, entries, default_provider.map(str::to_string))?;
        self.ensure_no_in_flight_provider_conflict(&plan)?;
        Ok(())
    }

    /// Validate and persist a whole-set provider save to `config.toml` and
    /// SQLite, then adopt it into memory.
    pub(crate) fn save_providers_wire(
        &mut self,
        entries: &[WireProviderEntry],
        default_provider: Option<String>,
        version: Option<&str>,
    ) -> anyhow::Result<WireStatus> {
        if self.reloading {
            return Err(BusyRefusal(PROVIDER_SAVE_RELOADING.to_string()).into());
        }
        self.check_admission(&Self::whole(super::InFlightKey::ProviderList))?;
        if version.is_some_and(|read| read != providers_version(&self.config)) {
            return Err(StaleSet::Providers.into());
        }

        let plan = build_provider_save_plan(&self.config, entries, default_provider)?;
        self.ensure_no_in_flight_provider_conflict(&plan)?;
        if plan_changes_nothing(&self.config, &plan) {
            return Ok(WireStatus::new("info", "Provider settings unchanged."));
        }

        let updated_at = Utc::now();
        let holds = super::admission::config_admission(&self.config, &plan.candidate).takes;
        let written = self.persist_provider_save(&plan, updated_at)?;
        self.answer_provider_save(plan, updated_at, written, &holds)
    }

    /// Answer a provider save as the persist step left it: saved, followed under
    /// a keyed busy, or followed while the file is put back.
    fn answer_provider_save(
        &mut self,
        plan: ProviderSavePlan,
        updated_at: DateTime<Utc>,
        written: ProviderSaveWritten,
        holds: &[crate::operations::Hold],
    ) -> anyhow::Result<WireStatus> {
        match written {
            ProviderSaveWritten::Saved => {}
            ProviderSaveWritten::StillWriting(pending) => {
                let writes = plan.candidate.clone();
                let busy = self.follow_config_save(
                    pending,
                    "the provider settings",
                    crate::engine::LateSaveFollowUp::Providers(Box::new(LateProviderSave {
                        plan,
                        updated_at,
                    })),
                    writes,
                    holds,
                );
                return Ok(WireStatus::from_update(&busy));
            }
            ProviderSaveWritten::PutBackStillWriting {
                pending,
                error,
                removed_note,
            } => {
                let busy = self.follow_config_save(
                    pending,
                    "the provider settings as they were before this save",
                    crate::engine::LateSaveFollowUp::PutBackProviders {
                        error,
                        removed_note,
                    },
                    self.config.clone(),
                    holds,
                );
                return Ok(WireStatus::from_update(&busy));
            }
            ProviderSaveWritten::PutBackFailed {
                error,
                restore_error,
            } => {
                let reload = self.reload_once_late_writes_end();
                let message = put_back_failed_sentence(&error, &restore_error, &reload);
                let record = crate::operations::mint_operation_id();
                self.open_operation(&record, crate::operations::OperationKind::ConfigWrite);
                self.operations.finish_awaiting_as(
                    &record,
                    crate::operations::OperationState::Partial,
                    &message,
                    None,
                    std::time::Instant::now(),
                );
                return Err(crate::wire::PartlySaved { message, record }.into());
            }
        }
        let status_text = self.apply_provider_save_to_memory(plan, updated_at);
        Ok(WireStatus::new("info", status_text))
    }

    /// A provider save written after its caller stopped waiting: commit its stored
    /// provider references and adopt it, as an in-time save would have.
    pub(crate) fn adopt_late_provider_save(
        &mut self,
        save: LateProviderSave,
    ) -> Result<(), String> {
        let LateProviderSave { plan, updated_at } = save;
        let needs_db = !plan.provider_replacements.is_empty()
            || !plan.started_renames.is_empty()
            || !plan.deleted.is_empty();
        if needs_db {
            let deleted_set: HashSet<&str> = plan.deleted.iter().map(String::as_str).collect();
            self.session_store
                .prepare_rewrite_providers(
                    &plan.provider_replacements,
                    &plan.started_renames,
                    &deleted_set,
                    updated_at,
                )
                .and_then(|tx| tx.commit().map_err(anyhow::Error::from))
                .map_err(|err| {
                    format!(
                        "dux finished writing the provider settings to config.toml, but \
                         updating the agents' stored provider references failed ({err:#})"
                    )
                })?;
        }
        self.apply_provider_save_to_memory(plan, updated_at);
        Ok(())
    }

    /// Stages SQLite updates in an uncommitted transaction, writes `config.toml`,
    /// then commits, putting the previous settings back if the commit fails. A write
    /// still running when the wait ends leaves the database as it was.
    fn persist_provider_save(
        &mut self,
        plan: &ProviderSavePlan,
        updated_at: DateTime<Utc>,
    ) -> anyhow::Result<ProviderSaveWritten> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(CommitFault(fault)) = self.late_config_saves.provider_commit_fault.take() {
            return self.persist_provider_save_with(plan, updated_at, |_| {
                fault();
                Err(rusqlite::Error::InvalidQuery)
            });
        }
        self.persist_provider_save_with(plan, updated_at, rusqlite::Transaction::commit)
    }

    /// Make the next provider save's commit of stored provider references fail,
    /// running `before_put_back` first, to test what follows such a failure.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_provider_commit(&mut self, before_put_back: impl FnOnce() + Send + 'static) {
        self.late_config_saves.provider_commit_fault = Some(CommitFault(Box::new(before_put_back)));
    }

    fn persist_provider_save_with<'s>(
        &'s self,
        plan: &ProviderSavePlan,
        updated_at: DateTime<Utc>,
        commit: impl FnOnce(rusqlite::Transaction<'s>) -> rusqlite::Result<()>,
    ) -> anyhow::Result<ProviderSaveWritten> {
        let deleted_set: HashSet<&str> = plan.deleted.iter().map(String::as_str).collect();
        let needs_db = !plan.provider_replacements.is_empty()
            || !plan.started_renames.is_empty()
            || !deleted_set.is_empty();

        let tx = if needs_db {
            Some(
                self.session_store
                    .prepare_rewrite_providers(
                        &plan.provider_replacements,
                        &plan.started_renames,
                        &deleted_set,
                        updated_at,
                    )
                    .map_err(|err| {
                        PersistenceError(format!(
                            "Could not save provider settings because updating stored provider \
                             references failed ({err:#}). Nothing was changed in config.toml or \
                             the session database. Check disk space and permissions, then try again."
                        ))
                    })?,
            )
        } else {
            None
        };

        match self
            .config_writer
            .save_eager_renaming_providers(plan.candidate.clone(), plan.renames.clone())
        {
            Ok(()) => {}
            Err(EagerSaveError::NotSaved(err)) => {
                drop(tx);
                return Err(PersistenceError(format!(
                    "Could not save provider settings because writing config.toml failed \
                     ({err}). Nothing was changed in config.toml or the session database. \
                     Check file permissions and disk space, then try again."
                ))
                .into());
            }
            Err(EagerSaveError::StillWriting(pending)) => {
                drop(tx);
                return Ok(ProviderSaveWritten::StillWriting(pending));
            }
        }

        if let Some(tx) = tx
            && let Err(err) = commit(tx)
        {
            // Writing memory's pre-save settings back, renames undone, restores
            // config.toml except the comments and hand-added keys of removed sections.
            let undo_renames = plan
                .renames
                .iter()
                .map(|(old, new)| (new.clone(), old.clone()))
                .collect();
            let removed_note = if plan.deleted.is_empty() {
                ""
            } else {
                ", but the sections of the providers this save removed came back without any \
                 comments or keys added by hand inside them"
            };
            return match self
                .config_writer
                .save_eager_renaming_providers(self.config.clone(), undo_renames)
            {
                Ok(()) => Err(PersistenceError(format!(
                    "Could not save provider settings because committing stored provider \
                     references failed ({err:#}). The provider settings in config.toml were \
                     put back{removed_note}. Check disk space and permissions, then try again."
                ))
                .into()),
                Err(EagerSaveError::NotSaved(restore_err)) => {
                    Ok(ProviderSaveWritten::PutBackFailed {
                        error: format!("{err:#}"),
                        restore_error: restore_err,
                    })
                }
                Err(EagerSaveError::StillWriting(pending)) => {
                    Ok(ProviderSaveWritten::PutBackStillWriting {
                        pending,
                        error: format!("{err:#}"),
                        removed_note,
                    })
                }
            };
        }
        Ok(ProviderSaveWritten::Saved)
    }

    fn apply_provider_save_to_memory(
        &mut self,
        plan: ProviderSavePlan,
        updated_at: DateTime<Utc>,
    ) -> StatusText {
        let deleted_set: HashSet<&str> = plan.deleted.iter().map(String::as_str).collect();
        let mut delete_summary = DeleteMoveSummary {
            moved_default: deleted_set.contains(plan.current_default.as_str()),
            moved_projects: Vec::new(),
            moved_agents: Vec::new(),
            moved_tabs: 0,
            running_moved: 0,
        };

        let old_config = std::mem::replace(&mut self.config, plan.candidate);
        // Pin deleted providers before remapping renames so a delete+rename onto
        // the same name keeps the deleted provider's config on live tabs.
        self.pin_removed_provider_configs(&old_config, Some(&deleted_set));
        self.rewrite_live_pins_and_drop_paste(&plan.started_renames);
        for project in &mut self.projects {
            if let Some(explicit) = project.explicit_default_provider.as_ref()
                && let Some(replacement) = plan.provider_replacements.get(explicit.as_str())
            {
                if deleted_set.contains(explicit.as_str()) {
                    delete_summary.moved_projects.push(project.name.clone());
                }
                project.explicit_default_provider = Some(ProviderKind::new(replacement));
            }
        }
        self.refresh_project_defaults();

        for session in &mut self.sessions {
            let mut touched = false;
            if let Some(replacement) = plan.provider_replacements.get(session.provider.as_str()) {
                let previous = session.provider.clone();
                let is_live = self.providers.contains_key(session.slot_tab_id());
                if deleted_set.contains(previous.as_str()) {
                    delete_summary.moved_agents.push(session.display_label());
                    if is_live {
                        delete_summary.running_moved += 1;
                        self.running_provider_pins
                            .entry(session.slot_tab_id().to_owned())
                            .or_insert(previous);
                    }
                }
                session.provider = ProviderKind::new(replacement);
                touched = true;
            }
            if !plan.started_renames.is_empty() || !deleted_set.is_empty() {
                let remapped = crate::storage::remap_started_providers(
                    &session.started_providers,
                    &plan.started_renames,
                    &deleted_set,
                );
                if remapped != session.started_providers {
                    session.started_providers = remapped;
                    touched = true;
                }
            }
            if touched {
                session.updated_at = updated_at;
            }
        }

        for tab in self.agent_tabs.values_mut() {
            if let Some(replacement) = plan.provider_replacements.get(tab.provider.as_str()) {
                let previous = tab.provider.clone();
                let tab_ref = TabIdRef::new(&tab.id);
                let is_live = self.providers.contains_key(tab_ref);
                if deleted_set.contains(previous.as_str()) {
                    delete_summary.moved_tabs += 1;
                    if is_live {
                        delete_summary.running_moved += 1;
                        self.running_provider_pins
                            .entry(TabId::new(tab.id.clone()))
                            .or_insert(previous);
                    }
                }
                tab.provider = ProviderKind::new(replacement);
            }
        }

        self.reconcile_missing_providers();

        match (!plan.renames.is_empty(), !plan.deleted.is_empty()) {
            (true, true) => crate::status_text![
                rename_status_message(&plan.renames),
                " ",
                delete_status_message(&plan.deleted, &plan.next_default, &delete_summary)
            ],
            (true, false) => rename_status_message(&plan.renames),
            (false, true) => {
                delete_status_message(&plan.deleted, &plan.next_default, &delete_summary)
            }
            (false, false) => "Saved provider settings.".into(),
        }
    }

    fn rewrite_live_pins_and_drop_paste(&mut self, started_renames: &HashMap<String, String>) {
        if started_renames.is_empty() {
            return;
        }
        let retired = |tab_id: &TabId| {
            self.pinned_provider_configs
                .get(tab_id)
                .is_some_and(|pinned| pinned.retired)
        };
        for (tab_id, pin) in &mut self.running_provider_pins {
            if retired(tab_id) {
                continue;
            }
            if let Some(new_name) = started_renames.get(pin.as_str()) {
                *pin = ProviderKind::new(new_name);
            }
        }
        for (tab_id, drop_paste) in &mut self.launched_drop_paste {
            if retired(tab_id) {
                continue;
            }
            if let Some(new_name) = started_renames.get(&drop_paste.provider) {
                drop_paste.provider.clone_from(new_name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{sample_session, test_engine};
    use crate::engine::{ReconnectMode, ReconnectPlan};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn renaming_provider_keeps_resume_eligibility_on_reconnect() {
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            ProviderCommandConfig {
                command: "sh".to_string(),
                args: vec!["-c".to_string(), "exec cat".to_string()],
                resume_args: Some(vec!["--continue".to_string()]),
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/resume");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        session.started_providers = vec!["mytool".to_string()];
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);

        let entries: Vec<WireProviderEntry> = engine
            .config
            .providers
            .commands
            .iter()
            .map(|(name, cfg)| {
                let norm = cfg.normalized_for_display();
                let renamed = (name == "mytool").then(|| "mytool".to_string());
                WireProviderEntry {
                    name: if name == "mytool" {
                        "mytool_v2".to_string()
                    } else {
                        name.clone()
                    },
                    renamed_from: renamed,
                    is_new: false,
                    settings: WireProviderSettings {
                        command: norm.command,
                        args: norm.args,
                        resume_args: norm.resume_args.unwrap_or_default(),
                        resume_wait_timeout_ms: norm.resume_wait_timeout_ms.unwrap_or(0),
                        install_hint: norm.install_hint,
                        forward_scroll: norm.forward_scroll,
                        web_dragdrop_paste: norm.web_dragdrop_paste,
                        cli: None,
                        track_conversations: true,
                        track_status: true,
                        approval_hook: true,
                    },
                }
            })
            .collect();

        engine
            .save_providers_wire(&entries, None, None)
            .expect("rename succeeds");

        let plan = engine
            .reconnect_plan("s1", ReconnectMode::Normal, (24, 80))
            .expect("reconnect plan");
        let ReconnectPlan::Launch {
            request, resume, ..
        } = plan
        else {
            panic!("expected Launch plan");
        };
        assert!(
            resume,
            "renamed provider must still resume prior conversation"
        );
        assert!(request.resume);
        assert_eq!(request.provider.as_str(), "mytool_v2");
        assert!(
            request
                .provider_config
                .interactive_args(crate::model::ConversationStart::Resume)
                .contains(&"--continue".to_string())
        );
    }

    fn wire_entries_from_config(config: &Config) -> Vec<WireProviderEntry> {
        config
            .providers
            .commands
            .iter()
            .map(|(name, cfg)| {
                let norm = cfg.normalized_for_display();
                WireProviderEntry {
                    name: name.clone(),
                    renamed_from: None,
                    is_new: false,
                    settings: WireProviderSettings {
                        command: norm.command,
                        args: norm.args,
                        resume_args: norm.resume_args.unwrap_or_default(),
                        resume_wait_timeout_ms: norm.resume_wait_timeout_ms.unwrap_or(0),
                        install_hint: norm.install_hint,
                        forward_scroll: norm.forward_scroll,
                        web_dragdrop_paste: norm.web_dragdrop_paste,
                        cli: None,
                        track_conversations: true,
                        track_status: true,
                        approval_hook: true,
                    },
                }
            })
            .collect()
    }

    #[test]
    fn deleting_pinned_provider_preserves_its_resume_timeout_during_sweep() {
        let (mut engine, tmp) = test_engine();
        engine.config.defaults.provider = "opencode".to_string();
        engine
            .config
            .providers
            .commands
            .get_mut("opencode")
            .expect("opencode")
            .resume_wait_timeout_ms = Some(3000);
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            ProviderCommandConfig {
                command: "sh".to_string(),
                args: vec!["-c".to_string(), "exec cat".to_string()],
                resume_wait_timeout_ms: None,
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/pinned-timeout");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        let slot_id = session.slot_tab_id().to_owned();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);

        let pty = crate::pty::PtyClient::spawn_with_env("cat", &[], tmp.path(), 24, 80, 100, &[])
            .expect("spawn live cat");
        engine.providers.insert(slot_id.clone(), pty);
        // Backdate past opencode's 3000ms timeout; mytool has no timeout (None/0ms).
        engine.resume_fallback_candidates.insert(
            slot_id.clone(),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(10))
                .expect("instant"),
        );

        let mut delete = wire_entries_from_config(&engine.config);
        delete.retain(|entry| entry.name != "mytool");
        engine
            .save_providers_wire(&delete, Some("opencode".to_string()), None)
            .expect("delete mytool");

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert!(
            reactions.is_empty(),
            "deleting mytool must not apply opencode's 3000ms hang timeout to the still-running mytool tab: {reactions:?}"
        );
        assert!(
            engine.providers.contains_key(&slot_id),
            "live mytool tab must stay alive"
        );
    }

    #[test]
    fn a_failed_commit_keeps_preference_changes_still_waiting_to_be_written() {
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            ProviderCommandConfig {
                command: "true".to_string(),
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/commit");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");

        let toggled = !engine.config.ui.copy_on_select;
        engine.config.ui.copy_on_select = toggled;
        engine.config_writer.save_lazy(engine.config.clone());

        let mut delete = wire_entries_from_config(&engine.config);
        delete.retain(|entry| entry.name != "mytool");
        let plan = build_provider_save_plan(&engine.config, &delete, None).expect("plan");
        let refused = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| Err(rusqlite::Error::InvalidQuery));
        let sentence = refused
            .expect_err("a failed commit must fail the save")
            .to_string();
        assert!(
            !sentence.contains("nothing was changed")
                && sentence.contains("without any comments or keys added by hand"),
            "the sentence must not promise the removed sections came back as they were: {sentence}"
        );
        engine.config_writer.flush();

        let text = std::fs::read_to_string(&engine.paths.config_path).expect("read config");
        let on_disk = crate::config::config_from_text_as_written(&text).expect("parse config");
        assert_eq!(
            on_disk.ui.copy_on_select, toggled,
            "a preference waiting to be written must survive the rollback:\n{text}"
        );
        assert!(
            on_disk.providers.commands.contains_key("mytool"),
            "the rollback must put the deleted provider back:\n{text}"
        );
    }

    /// An engine with `mytool` configured and one agent and project using it.
    fn engine_with_mytool_in_use() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = engine_with_mytool();
        let mut session = sample_session("s1", "p1", "feat");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        (engine, tmp)
    }

    fn save_without_mytool(engine: &Engine) -> ProviderSavePlan {
        build_provider_save_plan(&engine.config, &without_mytool(engine), None).expect("plan")
    }

    fn wait_for_the_late_save(engine: &mut Engine) {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the write ends");
            if matches!(event, crate::worker::WorkerEvent::ConfigSaveEnded { .. }) {
                let _ = engine.process_worker_event(event);
                return;
            }
        }
    }

    /// A provider save whose put-back is still being written answers with the
    /// busy, names its record, and ends by the commit failure that started it.
    #[test]
    fn a_provider_save_whose_put_back_is_still_being_written_is_followed() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;

        let (mut engine, _tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let config_path = engine.paths.config_path.clone();
        let mut held = None;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                held = Some(ConfigFileLock::acquire(&config_path).expect("hold the put-back"));
                // The save itself was given all the time it needs; the put-back,
                // stuck behind the held lock, is followed at once.
                engine
                    .config_writer
                    .set_eager_wait(std::time::Duration::ZERO);
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the put-back can still be writing");
        assert!(
            matches!(written, ProviderSaveWritten::PutBackStillWriting { .. }),
            "the put-back is followed"
        );

        let answer = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        assert_eq!(answer.tone, "busy", "{answer:?}");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");
        assert_eq!(
            engine
                .operations
                .view(&key, std::time::Instant::now())
                .map(|view| view.state),
            Some(OperationState::Running)
        );

        drop(held);
        wait_for_the_late_save(&mut engine);
        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Failed, "{view:?}");
        assert!(
            view.message
                .contains("committing stored provider references failed"),
            "the outcome names the commit failure: {view:?}"
        );
        assert!(view.message.contains("were put back"), "{view:?}");
    }

    /// The status a save's end reaction carries.
    fn status_in(reaction: crate::engine::EventReaction) -> crate::engine::StatusUpdate {
        fn find(reaction: crate::engine::EventReaction) -> Option<crate::engine::StatusUpdate> {
            match reaction {
                crate::engine::EventReaction::Status(status) => Some(status),
                crate::engine::EventReaction::Multi(parts) => parts.into_iter().find_map(find),
                _ => None,
            }
        }
        find(reaction).expect("the save ends on a status")
    }

    /// A provider save that landed and is already in use while dux cannot start
    /// reloading config.toml warns, says the change is in use, and its record
    /// succeeds.
    #[test]
    fn a_provider_save_in_use_when_the_reload_cannot_start_warns_and_succeeds() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;
        use crate::statusline::StatusTone;

        let (mut engine, _tmp) = engine_with_mytool_in_use();
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let mut entries = wire_entries_from_config(&engine.config);
        for entry in &mut entries {
            if entry.name == "mytool" {
                entry.settings.command = "cat".to_string();
            }
        }
        let plan = build_provider_save_plan(&engine.config, &entries, None).expect("plan");
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let held = ConfigFileLock::acquire(&engine.paths.config_path).expect("hold the write");
        let written = engine
            .persist_provider_save(&plan, Utc::now())
            .expect("the save is still writing");
        assert!(matches!(written, ProviderSaveWritten::StillWriting(_)));
        let answer = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        assert_eq!(answer.tone, "busy", "{answer:?}");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");
        drop(held);
        let ended = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the write ends");
            if matches!(&event, crate::worker::WorkerEvent::ConfigSaveEnded { key: ended, .. } if *ended == key)
            {
                break event;
            }
        };
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        assert!(!engine.reloading, "the reload did not start");
        let status = status_in(engine.process_worker_event(ended));
        assert_eq!(status.tone, StatusTone::Warning, "{status:?}");
        assert!(
            status.message.contains(
                "dux finished writing the provider settings to config.toml and the change is in \
                 use, but dux could not start reloading config.toml (config writer is busy; \
                 please retry), so reload the config to run with everything the file holds."
            ),
            "{status:?}"
        );
        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Succeeded, "{view:?}");
    }

    /// A provider put-back that lands while dux cannot start the reload after it
    /// still says why the save failed and tells the person to reload.
    #[test]
    fn a_late_put_back_that_lands_when_the_reload_cannot_start_says_so() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;
        use crate::statusline::StatusTone;

        let (mut engine, _tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let config_path = engine.paths.config_path.clone();
        let mut held = None;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                held = Some(ConfigFileLock::acquire(&config_path).expect("hold the put-back"));
                // The save itself was given all the time it needs; the put-back,
                // stuck behind the held lock, is followed at once.
                engine
                    .config_writer
                    .set_eager_wait(std::time::Duration::ZERO);
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the put-back can still be writing");
        assert!(
            matches!(written, ProviderSaveWritten::PutBackStillWriting { .. }),
            "the put-back is followed"
        );
        let answer = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        assert_eq!(answer.tone, "busy", "{answer:?}");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");

        drop(held);
        let ended = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the write ends");
            if matches!(&event, crate::worker::WorkerEvent::ConfigSaveEnded { key: ended, .. } if *ended == key)
            {
                break event;
            }
        };
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        assert!(!engine.reloading, "the reload did not start");
        let status = status_in(engine.process_worker_event(ended));
        assert_eq!(status.tone, StatusTone::Error, "{status:?}");
        assert!(
            status
                .message
                .contains("committing stored provider references failed"),
            "{status:?}"
        );
        assert!(status.message.contains("were put back"), "{status:?}");
        assert!(
            status.message.contains(
                "dux could not start reloading config.toml (config writer is busy; please \
                 retry), so reload the config to run with what the file holds."
            ),
            "the note about the reload must not be dropped: {status:?}"
        );
        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Failed, "{view:?}");
    }

    /// A provider write that lands while its stored references fail is partly
    /// applied: the file holds it, the agents' references do not.
    #[test]
    fn a_late_provider_write_whose_stored_references_fail_is_partly_applied() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;

        let (mut engine, _tmp) = engine_with_mytool_in_use();
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let held = ConfigFileLock::acquire(&engine.paths.config_path).expect("hold the write");
        let written = engine
            .persist_provider_save(&plan, Utc::now())
            .expect("the save is still writing");
        assert!(matches!(written, ProviderSaveWritten::StillWriting(_)));
        let answer = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        assert_eq!(answer.tone, "busy", "{answer:?}");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");

        let conn = rusqlite::Connection::open(&engine.paths.sessions_db_path).expect("open db");
        conn.execute_batch(
            "CREATE TRIGGER fail_session_update BEFORE UPDATE ON agent_sessions \
             BEGIN SELECT RAISE(ABORT, 'simulated db fault'); END;",
        )
        .expect("install failing trigger");
        drop(conn);

        drop(held);
        wait_for_the_late_save(&mut engine);
        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Partial, "{view:?}");
        assert!(
            view.message
                .contains("dux finished writing the provider settings to config.toml"),
            "the outcome names the half that landed: {view:?}"
        );
        assert!(
            view.message
                .contains("updating the agents' stored provider references failed"),
            "the outcome names the half that did not: {view:?}"
        );
    }

    /// A provider save whose commit failed and whose restoring write fails
    /// late is partly applied, and its sentence says dux is reloading the file
    /// itself rather than asking the person to reload it.
    #[test]
    fn a_late_failed_put_back_is_partly_applied_and_says_dux_reloads() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;

        let (mut engine, tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let config_path = engine.paths.config_path.clone();
        let mut held = None;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                held = Some(ConfigFileLock::acquire(&config_path).expect("hold the put-back"));
                // The save itself was given all the time it needs; the put-back,
                // stuck behind the held lock, is followed at once.
                engine
                    .config_writer
                    .set_eager_wait(std::time::Duration::ZERO);
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the put-back can still be writing");
        assert!(
            matches!(written, ProviderSaveWritten::PutBackStillWriting { .. }),
            "the put-back is followed"
        );
        let answer = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        assert_eq!(answer.tone, "busy", "{answer:?}");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");

        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        wait_for_the_late_save(&mut engine);
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();

        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Partial, "{view:?}");
        assert!(
            view.message
                .contains("and putting the provider settings in config.toml back also failed"),
            "{view:?}"
        );
        assert!(
            view.message.contains("dux is reloading config.toml"),
            "{view:?}"
        );
        assert!(
            !view.message.contains("reload configuration"),
            "the sentence must not ask for what dux does itself: {view:?}"
        );
        assert!(engine.reloading, "dux started the reload itself");
    }

    /// The same double failure reads the same way when the restoring write
    /// fails at once: the same sentence, and dux reloads the file itself.
    #[test]
    fn a_double_failure_at_once_reads_like_the_late_one() {
        let (mut engine, tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let mode = std::fs::Permissions::from_mode;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                std::fs::set_permissions(tmp.path(), mode(0o500)).expect("fail the put-back");
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the save answers");
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        let ProviderSaveWritten::PutBackFailed {
            ref error,
            ref restore_error,
        } = written
        else {
            panic!("expected the put-back to fail at once, got {written:?}");
        };
        let expected = put_back_failed_sentence(
            error,
            restore_error,
            &crate::engine::late_config_save::OwnReload::Started,
        );
        let refused = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect_err("the double failure fails the save");
        assert_eq!(format!("{refused:#}"), expected);
        assert!(
            expected.contains("dux is reloading config.toml"),
            "{expected}"
        );
        assert!(
            !expected.contains("reload configuration"),
            "the sentence must not ask for what dux does itself: {expected}"
        );
        assert!(engine.reloading, "dux started the reload itself");
        let partly = refused
            .downcast_ref::<crate::wire::PartlySaved>()
            .expect("a partly saved change");
        let view = engine
            .operations
            .view(&partly.record, std::time::Instant::now())
            .expect("a record");
        assert_eq!(
            view.state,
            crate::operations::OperationState::Partial,
            "{view:?}"
        );
        assert_eq!(view.message, expected);
    }

    /// A double failure at once while a config reload already runs says dux
    /// reloads after that one, never that it is reloading now.
    #[test]
    fn a_double_failure_at_once_during_a_reload_says_when_dux_reloads() {
        let (mut engine, tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let mode = std::fs::Permissions::from_mode;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                std::fs::set_permissions(tmp.path(), mode(0o500)).expect("fail the put-back");
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the save answers");
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        engine.reloading = true;
        let refused = engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect_err("the double failure fails the save");
        let sentence = format!("{refused:#}");
        assert!(!sentence.contains("is reloading"), "{sentence}");
        assert!(
            sentence.contains("right after the reload already running"),
            "{sentence}"
        );
        assert!(refused.downcast_ref::<crate::wire::PartlySaved>().is_some());
    }

    /// A late failed put-back that ends while another write to the file still
    /// runs says dux reloads once that write ends, and does not reload yet.
    #[test]
    fn a_late_failed_put_back_beside_another_write_says_dux_reloads_after_it() {
        use crate::config_write::ConfigFileLock;
        use crate::operations::OperationState;

        let (mut engine, tmp) = engine_with_mytool_in_use();
        let plan = save_without_mytool(&engine);
        let holds =
            super::super::admission::config_admission(&engine.config, &plan.candidate).takes;
        let config_path = engine.paths.config_path.clone();
        let mut held = None;
        let written = engine
            .persist_provider_save_with(&plan, Utc::now(), |_| {
                held = Some(ConfigFileLock::acquire(&config_path).expect("hold the put-back"));
                // The save itself was given all the time it needs; the put-back,
                // stuck behind the held lock, is followed at once.
                engine
                    .config_writer
                    .set_eager_wait(std::time::Duration::ZERO);
                Err(rusqlite::Error::InvalidQuery)
            })
            .expect("the put-back can still be writing");
        engine
            .answer_provider_save(plan, Utc::now(), written, &holds)
            .expect("answered with the busy");
        let key = engine
            .late_config_saves
            .command_left_writing()
            .expect("a record to wait on");
        let other = engine
            .apply_wire(crate::wire::WireCommand::SetSettings(
                crate::wire::SettingsPatch {
                    copy_on_select: Some(!engine.config.ui.copy_on_select),
                    ..Default::default()
                },
            ))
            .expect("another write is followed");
        assert!(other.still_writing, "{other:?}");

        let mode = std::fs::Permissions::from_mode;
        std::fs::set_permissions(tmp.path(), mode(0o500)).unwrap();
        drop(held);
        let ended = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the write ends");
            if matches!(&event, crate::worker::WorkerEvent::ConfigSaveEnded { key: ended, .. } if *ended == key)
            {
                break event;
            }
        };
        std::fs::set_permissions(tmp.path(), mode(0o700)).unwrap();
        let _ = engine.process_worker_event(ended);

        let view = engine
            .operations
            .view(&key, std::time::Instant::now())
            .expect("the record");
        assert_eq!(view.state, OperationState::Partial, "{view:?}");
        assert!(!view.message.contains("is reloading"), "{view:?}");
        assert!(view.message.contains("once the other writes"), "{view:?}");
        assert!(!engine.reloading, "the reload waits for the other write");
    }

    #[test]
    fn saving_bare_over_an_unreadable_paste_value_writes_bare() {
        let existing = ProviderCommandConfig {
            command: "mytool".to_string(),
            web_dragdrop_paste: Some("bogus".to_string()),
            ..Default::default()
        };
        let settings = WireProviderSettings {
            command: "mytool".to_string(),
            web_dragdrop_paste: Some("bare".to_string()),
            ..Default::default()
        };
        let saved = build_provider_config("mytool", &settings, Some(&existing)).expect("save");
        assert_eq!(saved.web_dragdrop_paste, None);
    }

    #[test]
    fn a_save_keeps_a_known_cli_refuses_another_and_writes_only_a_changed_tracking() {
        let settings = |cli: Option<&str>, track: bool| WireProviderSettings {
            command: "work-claude".to_string(),
            cli: cli.map(str::to_string),
            track_conversations: track,
            ..Default::default()
        };
        let saved =
            build_provider_config("mine", &settings(Some(" claude "), true), None).expect("save");
        assert_eq!(saved.cli.as_deref(), Some("claude"));
        let blank = build_provider_config("mine", &settings(Some("  "), true), None).expect("save");
        assert_eq!(blank.cli, None);

        let error = build_provider_config("mine", &settings(Some("gemini"), true), None)
            .expect_err("an unknown CLI is refused");
        assert!(format!("{error:#}").contains("gemini"), "{error:#}");

        let existing = ProviderCommandConfig {
            command: "work-claude".to_string(),
            ..Default::default()
        };
        let same =
            build_provider_config("mine", &settings(None, true), Some(&existing)).expect("save");
        assert_eq!(same.track_conversations, None, "absent already means true");
        let off =
            build_provider_config("mine", &settings(None, false), Some(&existing)).expect("save");
        assert_eq!(off.track_conversations, Some(false));
    }

    #[test]
    fn a_save_writes_track_status_for_any_command_only_when_it_is_false_or_shipped() {
        let settings = |track: bool| WireProviderSettings {
            command: "mytool".to_string(),
            track_status: track,
            ..Default::default()
        };
        let existing = ProviderCommandConfig {
            command: "mytool".to_string(),
            ..Default::default()
        };
        let same = build_provider_config("mine", &settings(true), Some(&existing)).expect("save");
        assert_eq!(same.track_status, None, "absent already means true");
        let off = build_provider_config("mine", &settings(false), Some(&existing)).expect("save");
        assert_eq!(off.track_status, Some(false));
        assert!(!off.tracks_status());

        let shipped = build_provider_config("claude", &settings(true), None).expect("save");
        assert_eq!(
            shipped.track_status,
            Some(true),
            "a shipped provider carries it"
        );
    }

    /// A provider set to false survives being listed, sent back with every provider as
    /// listed, saved and written to the file; its neighbours keep their own values.
    #[test]
    fn a_provider_that_tracks_nothing_is_still_so_after_a_save_of_every_provider() {
        let (mut engine, _tmp) = test_engine();
        let mut off = cat_provider(&[], None, crate::config::ScrollForwarding::Auto);
        off.track_conversations = Some(false);
        off.track_status = Some(false);
        engine
            .config
            .providers
            .commands
            .insert("quiet".to_string(), off);
        engine.config.providers.commands.insert(
            "chatty".to_string(),
            cat_provider(&[], None, crate::config::ScrollForwarding::Auto),
        );

        let entries: Vec<WireProviderEntry> = engine
            .config
            .providers
            .commands
            .iter()
            .map(|(name, cfg)| {
                let view = crate::viewmodel::ProviderSettingsView::from_config(cfg);
                assert_eq!(
                    (view.track_conversations, view.track_status),
                    (cfg.tracks_conversations(), cfg.tracks_status()),
                    "{name} is listed as configured"
                );
                WireProviderEntry {
                    name: name.clone(),
                    renamed_from: None,
                    is_new: false,
                    settings: WireProviderSettings::from(&view),
                }
            })
            .collect();
        engine
            .config_writer
            .save_eager(engine.config.clone())
            .expect("write the starting config");
        engine
            .save_providers_wire(&entries, None, None)
            .expect("save");
        engine.config_writer.flush();

        let text = std::fs::read_to_string(&engine.paths.config_path).expect("read config");
        let on_disk = crate::config::config_from_text_as_written(&text).expect("parse config");
        for (what, config) in [("memory", &engine.config), ("the file", &on_disk)] {
            let quiet = &config.providers.commands["quiet"];
            assert!(
                !quiet.tracks_conversations() && !quiet.tracks_status(),
                "quiet in {what}:\n{text}"
            );
            let chatty = &config.providers.commands["chatty"];
            assert!(
                chatty.tracks_conversations() && chatty.tracks_status(),
                "chatty in {what}:\n{text}"
            );
        }
    }

    #[test]
    fn a_cli_value_dux_does_not_know_stays_while_it_is_unchanged_and_is_refused_when_typed() {
        let existing = ProviderCommandConfig {
            command: "work-gemini".to_string(),
            cli: Some(" gemini ".to_string()),
            ..Default::default()
        };
        let settings = |cli: Option<&str>| WireProviderSettings {
            command: "work-gemini".to_string(),
            cli: cli.map(str::to_string),
            ..Default::default()
        };
        let kept = build_provider_config("mine", &settings(Some("gemini")), Some(&existing))
            .expect("an unrelated save keeps the value");
        assert_eq!(kept.cli.as_deref(), Some("gemini"));

        for typed in ["mistral", "Gemini"] {
            let error = build_provider_config("mine", &settings(Some(typed)), Some(&existing))
                .expect_err("a new unknown value is refused");
            let said = format!("{error:#}");
            assert!(
                said.contains("claude, codex, opencode, copilot, grok or agy"),
                "{said}"
            );
        }
        let cleared = build_provider_config("mine", &settings(None), Some(&existing)).expect("ok");
        assert_eq!(cleared.cli, None);
        let chosen = build_provider_config("mine", &settings(Some("grok")), Some(&existing))
            .expect("a known value replaces it");
        assert_eq!(chosen.cli.as_deref(), Some("grok"));
        build_provider_config("mine", &settings(Some("gemini")), None)
            .expect_err("a new provider cannot start with it");
    }

    fn cat_provider(
        resume_args: &[&str],
        timeout_ms: Option<u64>,
        forward_scroll: crate::config::ScrollForwarding,
    ) -> ProviderCommandConfig {
        ProviderCommandConfig {
            command: "sh".to_string(),
            args: vec!["-c".to_string(), "exec cat".to_string()],
            resume_args: (!resume_args.is_empty())
                .then(|| resume_args.iter().map(ToString::to_string).collect()),
            resume_wait_timeout_ms: timeout_ms,
            forward_scroll,
            ..Default::default()
        }
    }

    fn wait_for_launch(engine: &mut Engine) -> Vec<crate::engine::EventReaction> {
        let mut reactions = Vec::new();
        for _ in 0..300 {
            if let Ok(event) = engine.worker_rx.try_recv() {
                let ready = matches!(event, crate::worker::WorkerEvent::AgentLaunchReady(_));
                reactions.push(engine.process_worker_event(event));
                if ready {
                    return reactions;
                }
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the launch never became ready");
    }

    /// Agent `s1` on `mytool` with its slot tab launched, after `configure`
    /// set up the providers.
    fn launched_agent(
        configure: impl FnOnce(&mut Config),
    ) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        configure(&mut engine.config);
        let mut session = sample_session("s1", "p1", "feat/launched");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        session.started_providers = vec!["mytool".to_string()];
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let ReconnectPlan::Launch { request, .. } = engine
            .reconnect_plan("s1", ReconnectMode::Normal, (24, 80))
            .expect("reconnect plan")
        else {
            panic!("expected a launch");
        };
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch { request })
            .expect("dispatch");
        wait_for_launch(&mut engine);
        (engine, tmp)
    }

    #[test]
    fn editing_a_provider_leaves_a_running_tab_on_the_settings_it_started_with() {
        let (mut engine, _tmp) = launched_agent(|config| {
            config.providers.commands.insert(
                "mytool".to_string(),
                cat_provider(&[], None, crate::config::ScrollForwarding::Always),
            );
        });
        let slot = engine.sessions[0].slot_tab_id().to_owned();

        let mut edit = wire_entries_from_config(&engine.config);
        for entry in &mut edit {
            if entry.name == "mytool" {
                entry.settings.forward_scroll = crate::config::ScrollForwarding::Auto;
            }
        }
        engine
            .save_providers_wire(&edit, None, None)
            .expect("edit mytool");
        assert_eq!(
            engine
                .tab_provider_config(&slot, &ProviderKind::new("mytool"))
                .forward_scroll,
            crate::config::ScrollForwarding::Always,
            "the running tab keeps the scroll policy it started with"
        );
    }

    #[test]
    fn recreate_classifies_a_tab_by_what_it_runs_after_its_provider_is_replaced() {
        let (mut engine, _tmp) = launched_agent(|config| {
            config.providers.commands.insert(
                "mytool".to_string(),
                cat_provider(&["--continue"], None, crate::config::ScrollForwarding::Auto),
            );
            config.providers.commands.insert(
                "other".to_string(),
                cat_provider(&[], None, crate::config::ScrollForwarding::Auto),
            );
        });
        let mut replace = wire_entries_from_config(&engine.config);
        replace.retain(|entry| entry.name != "mytool");
        for entry in &mut replace {
            if entry.name == "other" {
                entry.name = "mytool".to_string();
                entry.renamed_from = Some("other".to_string());
            }
        }
        engine
            .save_providers_wire(&replace, None, None)
            .expect("delete mytool and rename other onto it");
        let running = engine.recreate_running_tabs("s1");
        assert_eq!(
            running.restartable,
            vec!["mytool".to_string()],
            "the running process is the deleted mytool, which resumes: {running:?}"
        );
    }

    #[test]
    fn keeping_a_reloaded_config_leaves_a_running_tab_on_its_launch_timeout() {
        let (mut engine, _tmp) = launched_agent(|config| {
            config.defaults.provider = "opencode".to_string();
            config
                .providers
                .commands
                .get_mut("opencode")
                .expect("opencode")
                .resume_wait_timeout_ms = Some(3000);
            config.providers.commands.insert(
                "mytool".to_string(),
                cat_provider(&["--continue"], None, crate::config::ScrollForwarding::Auto),
            );
        });
        let slot = engine.sessions[0].slot_tab_id().to_owned();
        engine.resume_fallback_candidates.insert(
            slot.clone(),
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(10))
                .expect("instant"),
        );
        let mut kept = engine.config.clone();
        kept.providers.commands.shift_remove("mytool");
        engine.keep_reloaded_config(kept);

        let reactions = engine.sweep_resume_fallbacks((24, 80));
        assert!(
            reactions.is_empty(),
            "mytool started with no hang timeout, so opencode's must not kill it: {reactions:?}"
        );
    }

    #[test]
    fn a_resume_fallback_after_a_provider_is_replaced_starts_the_provider_its_uses_moved_to() {
        let (mut engine, _tmp) = launched_agent(|config| {
            config.providers.commands.insert(
                "mytool".to_string(),
                cat_provider(
                    &["--continue"],
                    Some(1),
                    crate::config::ScrollForwarding::Auto,
                ),
            );
            config.providers.commands.insert(
                "other".to_string(),
                cat_provider(&[], None, crate::config::ScrollForwarding::Auto),
            );
        });
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("mytool"),
            sort_order: 1,
            created_at: Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        let request = engine
            .dormant_tab_launch_request("tab-1", (24, 80))
            .expect("tab launch");
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatch tab");
        wait_for_launch(&mut engine);
        let slot = engine.sessions[0].slot_tab_id().to_owned();
        let backdated = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .expect("instant");
        engine.resume_fallback_candidates.insert(slot, backdated);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("tab-1".to_string()), backdated);

        let mut replace = wire_entries_from_config(&engine.config);
        replace.retain(|entry| entry.name != "mytool");
        for entry in &mut replace {
            if entry.name == "other" {
                entry.name = "mytool".to_string();
                entry.renamed_from = Some("other".to_string());
            }
        }
        engine
            .save_providers_wire(&replace, None, None)
            .expect("delete mytool and rename other onto it");
        let moved_to = engine.config.default_provider();

        let swept = engine.sweep_resume_fallbacks((24, 80));
        assert_eq!(swept.len(), 2, "both tabs hang and are restarted fresh");
        let mut reactions = wait_for_launch(&mut engine);
        reactions.extend(wait_for_launch(&mut engine));
        let said = format!("{reactions:?}");
        let fresh = said
            .find("Started a fresh ")
            .map(|at| &said[at..(at + 200).min(said.len())])
            .expect("the slot tab says what it started");
        assert!(
            fresh.contains(moved_to.as_str()) && !fresh.contains("mytool"),
            "the slot tab must name the provider it started: {fresh}"
        );
        let session = engine.sessions[0].clone();
        assert_eq!(
            engine.tab_running_provider(&session, TabIdRef::new("tab-1")),
            moved_to,
            "the extra tab must start the provider its uses moved to, not the renamed one"
        );
        assert!(
            !session.started_providers.iter().any(|p| p == "mytool"),
            "nothing started the new mytool: {:?}",
            session.started_providers
        );
    }

    fn engine_with_mytool() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            cat_provider(&[], None, crate::config::ScrollForwarding::Auto),
        );
        (engine, tmp)
    }

    fn without_mytool(engine: &Engine) -> Vec<WireProviderEntry> {
        let mut entries = wire_entries_from_config(&engine.config);
        entries.retain(|entry| entry.name != "mytool");
        entries
    }

    /// A save that removes or renames a provider is refused, with the busy
    /// sentence, while anything that changes an agent, a tab or a project is in
    /// flight, whatever provider it involves; a save that only edits is not.
    #[test]
    fn a_rename_or_delete_waits_for_any_agent_tab_or_project_work_and_an_edit_does_not() {
        use crate::engine::InFlightKey;
        use crate::operations::{Hold, OperationKind};
        type MakeBusy = Box<dyn Fn(&mut Engine)>;
        let busy: Vec<(&str, MakeBusy)> = vec![
            (
                "an agent being created",
                Box::new(|e: &mut Engine| {
                    e.mark_in_flight(InFlightKey::CreateAgent);
                }),
            ),
            (
                "an unrelated tab launching",
                Box::new(|e: &mut Engine| {
                    e.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("other-slot")));
                }),
            ),
            (
                "a working copy being checked out again",
                Box::new(|e: &mut Engine| {
                    e.mark_in_flight(InFlightKey::RecreateWorkingCopy("other".to_string()));
                }),
            ),
            (
                "a project setting being written",
                Box::new(|e: &mut Engine| e.project_writes_in_flight = 1),
            ),
            (
                "an agent being removed",
                Box::new(|e: &mut Engine| {
                    e.closing_sessions.insert("other".to_string());
                }),
            ),
            (
                "a followed project removal",
                Box::new(|e: &mut Engine| {
                    e.open_operation("op-remove", OperationKind::ProjectRemove);
                    e.operations
                        .admit(
                            Some("op-remove"),
                            &[],
                            &[Hold::exclusive(InFlightKey::Project("p9".to_string()))],
                        )
                        .unwrap();
                }),
            ),
            (
                "a followed tab close",
                Box::new(|e: &mut Engine| {
                    e.open_operation("op-close", OperationKind::TabClose);
                    e.operations
                        .admit(
                            Some("op-close"),
                            &[],
                            &[Hold::exclusive(InFlightKey::Tab(TabId::new("t9")))],
                        )
                        .unwrap();
                }),
            ),
        ];
        for (what, make_busy) in busy {
            let (mut engine, _tmp) = engine_with_mytool();
            make_busy(&mut engine);
            let refused = engine
                .save_providers_wire(&without_mytool(&engine), None, None)
                .expect_err(what);
            assert_eq!(refused.to_string(), PROVIDER_SAVE_BUSY, "{what}");
            assert!(
                engine.config.providers.commands.contains_key("mytool"),
                "{what}"
            );

            let mut edit = wire_entries_from_config(&engine.config);
            for entry in &mut edit {
                if entry.name == "mytool" {
                    entry.settings.args = vec!["--verbose".to_string()];
                }
            }
            engine
                .save_providers_wire(&edit, None, None)
                .unwrap_or_else(|error| panic!("an edit during {what}: {error}"));
        }
    }

    fn committed_repo(root: &std::path::Path) -> std::path::PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "--initial-branch=main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "t"],
        ] {
            let ok = crate::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        }
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        for args in [&["add", "."][..], &["commit", "-q", "-m", "init"]] {
            let ok = crate::test_git::fixture_git()
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        }
        repo
    }

    fn chips_of(error: &anyhow::Error) -> Vec<String> {
        crate::answer::reason_of(error)
            .segments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// A refused provider save names the provider as a chip in every sentence
    /// it can say about one, and its plain spelling keeps the quotation marks.
    #[test]
    fn a_refused_provider_save_carries_the_provider_as_a_name() {
        let settings = |command: &str| WireProviderSettings {
            command: command.to_string(),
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
        let entry = |name: &str, renamed_from: Option<&str>| WireProviderEntry {
            name: name.to_string(),
            renamed_from: renamed_from.map(str::to_string),
            is_new: false,
            settings: settings("true"),
        };

        let error = build_provider_config("mine", &settings("  "), None).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Provider \"mine\" has no command.")
        );
        assert_eq!(chips_of(&error), ["mine"]);

        let entries = [entry("myclaude", Some("claude"))];
        let existing: IndexMap<String, ProviderCommandConfig> = default_provider_commands()
            .into_iter()
            .map(|(name, config)| (name.to_string(), config))
            .collect();
        let Err(error) = validate_entries(&entries, &existing) else {
            panic!("a built-in provider cannot be renamed");
        };
        assert!(
            error
                .to_string()
                .starts_with("Built-in provider \"claude\" cannot be renamed."),
            "{error}"
        );
        assert_eq!(chips_of(&error), ["claude", "claude"]);

        let error = anyhow::Error::new(DefaultRemoved("grok".to_string()));
        assert!(
            error
                .to_string()
                .starts_with("Provider \"grok\" is the default")
        );
        assert_eq!(chips_of(&error), ["grok"]);
    }

    fn save_wire(engine: &mut Engine, providers: Vec<WireProviderEntry>) -> anyhow::Result<()> {
        engine
            .apply_wire(crate::wire::WireCommand::SaveProviders {
                providers,
                default_provider: None,
                version: None,
            })
            .map(drop)
    }

    fn create_in(project: crate::model::Project, name: &str) -> crate::engine::Command {
        crate::engine::Command::DispatchCreateAgentRequest {
            request: Box::new(crate::worker::CreateAgentRequest::NewProject {
                project,
                custom_name: Some(name.to_string()),
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            }),
            busy_message: "Creating\u{2026}".to_string().into(),
            term_size: (80, 24),
        }
    }

    /// A browser's agent create from a pull request that nobody follows is
    /// agent work from the moment it is asked for: while `gh` looks the pull
    /// request up, a delete of a provider is refused as busy.
    #[test]
    fn a_delete_waits_for_a_pull_request_create_nobody_follows() {
        let (mut engine, tmp) = engine_with_mytool();
        let repo = committed_repo(tmp.path());
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine
            .projects
            .push(crate::engine::test_support::sample_project(
                "p1",
                repo.to_str().unwrap(),
            ));
        engine
            .apply_wire(crate::wire::WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "from-pr".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect("the lookup starts");

        let without = without_mytool(&engine);
        let refused = save_wire(&mut engine, without)
            .expect_err("a delete while the pull request is looked up");
        assert_eq!(refused.to_string(), PROVIDER_SAVE_BUSY);
        assert!(engine.config.providers.commands.contains_key("mytool"));
    }

    /// A project deletion that waited for a create is still in flight after
    /// the create lands and before the deletion goes on: a delete of a
    /// provider is refused as busy in that window too.
    #[test]
    fn a_delete_waits_for_a_project_deletion_that_waited_for_a_create() {
        let (mut engine, tmp) = engine_with_mytool();
        engine.config.removal_wait_seconds = 600;
        let repo = committed_repo(tmp.path());
        let project = crate::engine::test_support::sample_project("p1", repo.to_str().unwrap());
        engine.projects.push(project.clone());
        engine.apply(create_in(project, "fresh")).expect("create");
        engine
            .apply(crate::engine::Command::DeleteProject {
                project_id: "p1".into(),
                project_name: "p1-name".into(),
            })
            .expect("delete the project");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(deadline - std::time::Instant::now())
                .expect("the create never landed");
            let landed = matches!(event, crate::worker::WorkerEvent::AgentLaunchReady(_));
            assert!(
                !matches!(
                    event,
                    crate::worker::WorkerEvent::ProjectDeletionContinue { .. }
                ),
                "the deletion went on before the create landed"
            );
            engine.process_worker_event(event);
            if landed {
                break;
            }
        }
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::CreateAgent),
            "the create is over"
        );
        assert!(
            engine.projects.iter().any(|project| project.id == "p1"),
            "the deletion has not gone on yet"
        );

        let without = without_mytool(&engine);
        let refused = save_wire(&mut engine, without)
            .expect_err("a delete while the project deletion is about to go on");
        assert_eq!(refused.to_string(), PROVIDER_SAVE_BUSY);
    }

    /// A create asked for before a rename and dispatched after it (a create
    /// prompt left open in the terminal UI) starts the provider the project
    /// names now, not the one its request was built with.
    #[test]
    fn a_create_built_before_a_rename_starts_the_renamed_provider() {
        let (mut engine, tmp) = engine_with_mytool();
        let repo = committed_repo(tmp.path());
        let mut project = crate::engine::test_support::sample_project("p1", repo.to_str().unwrap());
        project.explicit_default_provider = Some(ProviderKind::new("mytool"));
        project.default_provider = ProviderKind::new("mytool");
        engine
            .session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: "p1".to_string(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: Some("mytool".to_string()),
                leading_branch: project.leading_branch.clone(),
                auto_reopen_agents: None,
                startup_command: None,
                env: project.env.clone(),
            })
            .unwrap();
        engine.projects.push(project.clone());
        let stale = create_in(project, "late");

        let mut renamed = wire_entries_from_config(&engine.config);
        for entry in &mut renamed {
            if entry.name == "mytool" {
                entry.name = "mytool2".to_string();
                entry.renamed_from = Some("mytool".to_string());
            }
        }
        save_wire(&mut engine, renamed).expect("rename");
        assert_eq!(engine.projects[0].default_provider.as_str(), "mytool2");

        engine.apply(stale).expect("create");
        wait_for_launch(&mut engine);
        assert_eq!(engine.sessions.len(), 1, "the agent was created");
        assert_eq!(engine.sessions[0].provider.as_str(), "mytool2");
    }

    /// A launch that lands after a reload removed its provider runs the removed
    /// one: a provider added later under the same name is not what it runs.
    #[test]
    fn a_launch_that_lands_after_a_reload_removed_its_provider_runs_the_removed_one() {
        let (mut engine, tmp) = engine_with_mytool();
        let mut session = sample_session("s1", "p1", "feat/late");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let ReconnectPlan::Launch { request, .. } = engine
            .reconnect_plan("s1", ReconnectMode::Normal, (24, 80))
            .expect("reconnect plan")
        else {
            panic!("expected a launch");
        };
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch { request })
            .expect("dispatch");

        let mut reloaded = engine.config.clone();
        reloaded.providers.commands.shift_remove("mytool");
        engine.apply_reloaded_config(reloaded).expect("reload");
        wait_for_launch(&mut engine);

        let mut entries = wire_entries_from_config(&engine.config);
        let mut fresh = entries[0].clone();
        fresh.name = "mytool".to_string();
        fresh.is_new = true;
        entries.push(fresh);
        save_wire(&mut engine, entries).expect("add a new mytool");

        let slot = engine.sessions[0].slot_tab_id().to_owned();
        assert!(
            engine.tab_runs_a_removed_provider(slot.as_ref_id()),
            "the tab runs the removed mytool, not the new one"
        );
    }
}
