//! Whole-set save for `[providers.*]` and `[defaults] provider`: validation,
//! version check, config persistence, SQLite rewrite, and memory adoption.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use indexmap::IndexMap;

use crate::config::{
    Config, ProviderCommandConfig, WebDragDropPaste, default_provider_commands,
    is_built_in_provider, is_valid_provider_name, shipped_provider_config,
};
use crate::ids::{TabId, TabIdRef};
use crate::model::ProviderKind;
use crate::status_text::StatusText;
use crate::wire::{
    PersistenceError, StaleSet, WireProviderEntry, WireProviderSettings, WireStatus,
    providers_version,
};

use super::Engine;

const MAX_NAMED_IN_SUMMARY: usize = 3;

fn build_provider_config(
    name: &str,
    settings: &WireProviderSettings,
    existing: Option<&ProviderCommandConfig>,
) -> anyhow::Result<ProviderCommandConfig> {
    let command = settings.command.trim();
    if command.is_empty() {
        anyhow::bail!(
            "Provider \"{name}\" has no command. Enter the program to run for it and try again."
        );
    }

    let paste = match settings
        .web_dragdrop_paste
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => WebDragDropPaste::Bare,
        Some(raw) => WebDragDropPaste::parse(raw).ok_or_else(|| {
            anyhow::anyhow!(
                "Provider \"{name}\" has an unknown file-drop paste format \"{raw}\". \
                 Choose bare, single_quoted, double_quoted, or backslash_escaped."
            )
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
        anyhow::bail!(
            "Provider \"{name}\" has a resume wait timeout of {} ms, which is too large \
             to save in config.toml. Choose a timeout of at most {} ms and try again.",
            settings.resume_wait_timeout_ms,
            i64::MAX
        );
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

    let install_hint = settings
        .install_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let web_dragdrop_paste = if let Some(prev) = existing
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
        install_hint,
        forward_scroll: settings.forward_scroll,
        web_dragdrop_paste,
    })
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

/// Classify which existing non-built-in providers a whole-set save deletes or
/// renames, treating rename targets and new entries as new names rather than
/// kept identities. Each entry is its name, the name it is renamed from, and
/// whether it is new.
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
            anyhow::bail!(
                "Provider name \"{}\" is not valid: use only ASCII letters, digits, \
                 hyphens, and underscores. Change the name and try again.",
                entry.name
            );
        }
        if !new_names.insert(entry.name.as_str()) {
            anyhow::bail!(
                "Provider name \"{}\" appears more than once. Give each provider a \
                 distinct name and try again.",
                entry.name
            );
        }
        if entry.is_new {
            if let Some(old) = entry.renamed_from.as_deref() {
                anyhow::bail!(
                    "Provider \"{}\" is marked as new but also as renamed from \"{old}\". \
                     Reload the provider list and try again.",
                    entry.name
                );
            }
            if is_built_in_provider(&entry.name) {
                anyhow::bail!(
                    "A new provider cannot take the name of built-in provider \"{}\". \
                     Choose another name and try again.",
                    entry.name
                );
            }
        }
        if let Some(old) = entry
            .renamed_from
            .as_deref()
            .filter(|old| *old != entry.name.as_str())
        {
            if is_built_in_provider(old) {
                anyhow::bail!(
                    "Built-in provider \"{old}\" cannot be renamed. Keep its name as \
                     \"{old}\" and edit its settings instead."
                );
            }
            if is_built_in_provider(&entry.name) {
                anyhow::bail!(
                    "Provider \"{old}\" cannot be renamed to built-in provider \"{}\". \
                     Choose a name that is not one of dux's built-in providers and try again.",
                    entry.name
                );
            }
            if !existing.contains_key(old) {
                anyhow::bail!(
                    "Cannot rename provider \"{old}\" because it is not configured. \
                     Reload the provider list and try again."
                );
            }
            if renamed_from_map.insert(old, entry.name.as_str()).is_some() {
                anyhow::bail!(
                    "Provider \"{old}\" cannot be renamed more than once. Keep a single \
                     entry for \"{old}\" and try again."
                );
            }
            renames.push((old.to_string(), entry.name.clone()));
        } else if !entry.is_new {
            kept_names.insert(entry.name.as_str());
        }
    }

    for (built_in, _) in default_provider_commands() {
        if !kept_names.contains(built_in) {
            anyhow::bail!(
                "Built-in provider \"{built_in}\" cannot be removed. Keep \"{built_in}\" \
                 in the list; you can edit its settings or put back its shipped values."
            );
        }
    }

    Ok(ValidatedEntries {
        new_names,
        renamed_from_map,
        renames,
    })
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
                anyhow::bail!(
                    "Default provider \"{wanted}\" is not in the saved provider list. \
                     Choose an existing provider as the default for new agents and try again."
                );
            }
            Ok(wanted)
        }
        None => {
            if let Some(renamed_to) = renamed_from_map.get(current_default) {
                Ok((*renamed_to).to_string())
            } else if deleted_set.contains(current_default) {
                anyhow::bail!(
                    "Provider \"{current_default}\" is the default for new agents and cannot be \
                     removed without picking a new default. Choose another provider as the \
                     default for new agents and try again."
                );
            } else {
                Ok(current_default.to_string())
            }
        }
    }
}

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

impl Engine {
    fn ensure_no_in_flight_provider_conflict(&self, plan: &ProviderSavePlan) -> anyhow::Result<()> {
        if plan.deleted.is_empty() && plan.renames.is_empty() {
            return Ok(());
        }
        if self.is_in_flight(&super::InFlightKey::CreateAgent) {
            anyhow::bail!(
                "An agent is being created right now, so providers cannot be renamed or removed \
                 yet. Wait for it to finish starting and try again."
            );
        }
        let deleted_set: HashSet<&str> = plan.deleted.iter().map(String::as_str).collect();
        let affected = |name: &str| {
            deleted_set.contains(name) || plan.provider_replacements.contains_key(name)
        };
        if let Some((project_id, _)) = self
            .pending_project_provider_updates
            .iter()
            .find(|(_, provider)| provider.as_ref().is_some_and(|p| affected(p.as_str())))
        {
            let name = self
                .projects
                .iter()
                .find(|project| &project.id == project_id)
                .map_or_else(|| project_id.clone(), |project| project.name.clone());
            anyhow::bail!(
                "The default provider of project \"{name}\" is being saved right now, so \
                 providers cannot be renamed or removed yet. Wait for it to finish and try again."
            );
        }
        // A launch starts its configured provider, or the fallback when that is
        // not configured, or the provider a restart pinned for it.
        let launching_affected = |tab_id: &TabIdRef, configured: &ProviderKind| {
            self.is_in_flight(&super::InFlightKey::AgentLaunch(tab_id.to_owned()))
                && (affected(configured.as_str())
                    || affected(
                        crate::config::resolve_provider(&self.config, configured)
                            .provider
                            .as_str(),
                    )
                    || self
                        .running_provider_pins
                        .get(tab_id)
                        .is_some_and(|pinned| affected(pinned.as_str())))
        };
        for session in &self.sessions {
            let history_affected = session
                .started_providers
                .iter()
                .any(|started| affected(started.as_str()));
            let slot = session.slot_tab_id();
            if launching_affected(slot, &session.provider)
                || (history_affected
                    && self.is_in_flight(&super::InFlightKey::AgentLaunch(slot.to_owned())))
            {
                anyhow::bail!(
                    "Agent \"{}\" is starting right now, so its provider cannot be renamed or \
                     removed yet. Wait for it to finish starting and try again.",
                    session.display_label()
                );
            }
        }
        for tab in self.agent_tabs.values() {
            if launching_affected(TabIdRef::new(&tab.id), &tab.provider) {
                let label = self.session_by_id(&tab.session_id).map_or_else(
                    || tab.session_id.clone(),
                    crate::model::AgentSession::display_label,
                );
                anyhow::bail!(
                    "A tab on agent \"{label}\" is starting right now, so its provider cannot be \
                     renamed or removed yet. Wait for it to finish starting and try again."
                );
            }
        }
        Ok(())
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
            anyhow::bail!(
                "Configuration is reloading right now, so providers were not saved. \
                 Wait for the reload to finish and try again."
            );
        }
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
            anyhow::bail!(
                "Configuration is reloading right now, so providers were not saved. \
                 Wait for the reload to finish and try again."
            );
        }
        if version.is_some_and(|read| read != providers_version(&self.config)) {
            return Err(StaleSet::Providers.into());
        }

        let plan = build_provider_save_plan(&self.config, entries, default_provider)?;
        self.ensure_no_in_flight_provider_conflict(&plan)?;
        let same_order = plan.candidate.providers.commands.keys().eq(self
            .config
            .providers
            .commands
            .keys());
        let repairing_default = self.config.missing_default_provider.as_deref().is_some();
        if plan.candidate == self.config
            && same_order
            && plan.deleted.is_empty()
            && plan.renames.is_empty()
            && !repairing_default
        {
            return Ok(WireStatus::new("info", "Provider settings unchanged."));
        }

        let updated_at = Utc::now();
        self.persist_provider_save(&plan, updated_at)?;
        let status_text = self.apply_provider_save_to_memory(plan, updated_at);
        Ok(WireStatus::new("info", status_text))
    }

    /// Stage SQLite updates inside an uncommitted transaction before writing
    /// `config.toml`, then commit; writes the previous settings back to
    /// `config.toml` if the commit fails.
    fn persist_provider_save(
        &self,
        plan: &ProviderSavePlan,
        updated_at: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        self.persist_provider_save_with(plan, updated_at, rusqlite::Transaction::commit)
    }

    fn persist_provider_save_with<'s>(
        &'s self,
        plan: &ProviderSavePlan,
        updated_at: DateTime<Utc>,
        commit: impl FnOnce(rusqlite::Transaction<'s>) -> rusqlite::Result<()>,
    ) -> anyhow::Result<()> {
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

        if let Err(err) = self.config_writer.save_eager(plan.candidate.clone()) {
            drop(tx);
            return Err(PersistenceError(format!(
                "Could not save provider settings because writing config.toml failed ({err}). \
                 Nothing was changed in config.toml or the session database. Check file \
                 permissions and disk space, then try again."
            ))
            .into());
        }

        if let Some(tx) = tx
            && let Err(err) = commit(tx)
        {
            // Memory still holds the settings from before this save, so saving
            // it again puts back what this save wrote, and nothing else: a
            // preference change still waiting to be written is in both.
            return match self.config_writer.save_eager(self.config.clone()) {
                Ok(()) => Err(PersistenceError(format!(
                    "Could not save provider settings because committing stored provider \
                     references failed ({err:#}). The provider settings in config.toml were \
                     put back, so nothing was changed. Check disk space and permissions, then \
                     try again."
                ))
                .into()),
                Err(restore_err) => Err(PersistenceError(format!(
                    "Could not save provider settings because committing stored provider \
                     references failed ({err:#}), and putting the provider settings in \
                     config.toml back also failed ({restore_err}). Check config.toml and reload \
                     configuration before trying again."
                ))
                .into()),
            };
        }
        Ok(())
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

        for restart in &mut self.pending_tab_restarts {
            for (_, provider) in &mut restart.tabs {
                if let Some(replacement) = plan.provider_replacements.get(provider.as_str()) {
                    *provider = ProviderKind::new(replacement);
                }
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
                    },
                }
            })
            .collect()
    }

    #[test]
    fn save_providers_updates_pending_tab_restarts_on_rename_and_delete() {
        let (mut engine, tmp) = test_engine();
        engine.config.providers.commands.insert(
            "mytool".to_string(),
            ProviderCommandConfig {
                command: "sh".to_string(),
                args: vec!["-c".to_string(), "exec cat".to_string()],
                ..Default::default()
            },
        );
        let mut session = sample_session("s1", "p1", "feat/recreate");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = ProviderKind::new("mytool");
        let slot_id = session.slot_tab_id().to_owned();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);

        let op = crate::engine::status_op("Recreating...")
            .resolve_in_handler(|_| crate::engine::Final::info("done"));
        engine
            .pending_tab_restarts
            .push(crate::engine::lifecycle::PendingTabRestart {
                session_id: "s1".to_string(),
                op,
                branch: crate::working_copy::RecreatedBranch::RecreatedFrom(
                    "feat/recreate".to_string(),
                ),
                live: crate::working_copy::RunningTabs::default(),
                pending_ids: std::collections::HashSet::from([slot_id.as_str().to_string()]),
                tabs: vec![(slot_id.clone(), ProviderKind::new("mytool"))],
                forced: false,
                grace_seconds: 5,
                stopped: std::collections::HashSet::new(),
                agent_deleted: false,
                report: crate::working_copy::TabRestartReport::default(),
                dispatched: false,
                launching: HashMap::new(),
                resuming: HashMap::new(),
            });

        let mut rename = wire_entries_from_config(&engine.config);
        for entry in &mut rename {
            if entry.name == "mytool" {
                entry.name = "mytool_v2".to_string();
                entry.renamed_from = Some("mytool".to_string());
            }
        }
        engine
            .save_providers_wire(&rename, None, None)
            .expect("rename succeeds");
        assert_eq!(
            engine.pending_tab_restarts[0].tabs[0].1.as_str(),
            "mytool_v2",
            "pending_tab_restarts must follow provider rename"
        );

        let mut delete = wire_entries_from_config(&engine.config);
        delete.retain(|entry| entry.name != "mytool_v2");
        engine
            .save_providers_wire(&delete, Some("claude".to_string()), None)
            .expect("delete succeeds");
        assert_eq!(
            engine.pending_tab_restarts[0].tabs[0].1.as_str(),
            "claude",
            "pending_tab_restarts must move to replacement default on delete"
        );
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
        assert!(refused.is_err(), "a failed commit must fail the save");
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

    fn cat_provider(
        resume_args: &[&str],
        timeout_ms: Option<u64>,
        forward_scroll: Option<bool>,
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
            config
                .providers
                .commands
                .insert("mytool".to_string(), cat_provider(&[], None, Some(true)));
        });
        let slot = engine.sessions[0].slot_tab_id().to_owned();

        let mut edit = wire_entries_from_config(&engine.config);
        for entry in &mut edit {
            if entry.name == "mytool" {
                entry.settings.forward_scroll = Some(false);
            }
        }
        engine
            .save_providers_wire(&edit, None, None)
            .expect("edit mytool");
        assert_eq!(
            engine
                .tab_provider_config(&slot, &ProviderKind::new("mytool"))
                .forward_scroll,
            Some(true),
            "the running tab keeps the scroll policy it started with"
        );
    }

    #[test]
    fn recreate_classifies_a_tab_by_what_it_runs_after_its_provider_is_replaced() {
        let (mut engine, _tmp) = launched_agent(|config| {
            config.providers.commands.insert(
                "mytool".to_string(),
                cat_provider(&["--continue"], None, None),
            );
            config
                .providers
                .commands
                .insert("other".to_string(), cat_provider(&[], None, None));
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
                cat_provider(&["--continue"], None, None),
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
                cat_provider(&["--continue"], Some(1), None),
            );
            config
                .providers
                .commands
                .insert("other".to_string(), cat_provider(&[], None, None));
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
        engine
            .config
            .providers
            .commands
            .insert("mytool".to_string(), cat_provider(&[], None, None));
        (engine, tmp)
    }

    fn without_mytool(engine: &Engine) -> Vec<WireProviderEntry> {
        let mut entries = wire_entries_from_config(&engine.config);
        entries.retain(|entry| entry.name != "mytool");
        entries
    }

    #[test]
    fn a_save_waits_for_a_project_default_still_being_written_with_that_provider() {
        let (mut engine, tmp) = engine_with_mytool();
        let project = crate::engine::test_support::sample_project(
            "p1",
            tmp.path().to_str().expect("utf-8 path"),
        );
        engine
            .session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: project.id.clone(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .unwrap();
        engine.projects.push(project);
        engine
            .apply(crate::engine::Command::PersistProject {
                action: Box::new(
                    crate::worker::ProjectPersistenceAction::UpdateDefaultProvider {
                        project_id: "p1".to_string(),
                        project_name: "p1-name".to_string(),
                        provider: Some(ProviderKind::new("mytool")),
                        global_default: engine.config.default_provider(),
                    },
                ),
                status_op_id: None,
            })
            .expect("start the project save");

        let refused = engine.save_providers_wire(&without_mytool(&engine), None, None);
        assert!(
            refused.is_err(),
            "deleting mytool while a project default naming it is being saved must wait"
        );
    }

    #[test]
    fn a_save_waits_for_a_launch_falling_back_to_the_provider_it_removes() {
        let (mut engine, _tmp) = engine_with_mytool();
        engine.config.defaults.provider = "mytool".to_string();
        let mut session = sample_session("s1", "p1", "feat/ghost");
        session.provider = ProviderKind::new("ghost");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(slot));

        let refused =
            engine.save_providers_wire(&without_mytool(&engine), Some("claude".to_string()), None);
        assert!(
            refused.is_err(),
            "a launch of ghost is starting mytool, so mytool cannot be removed yet"
        );
    }

    #[test]
    fn a_restart_waiting_to_start_a_removed_provider_counts_as_a_change_to_its_agent() {
        let (mut engine, _tmp) = engine_with_mytool();
        let session = sample_session("s1", "p1", "feat/restart");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        let op = crate::engine::status_op("Recreating...")
            .resolve_in_handler(|_| crate::engine::Final::info("done"));
        engine
            .pending_tab_restarts
            .push(crate::engine::lifecycle::PendingTabRestart {
                session_id: "s1".to_string(),
                op,
                branch: crate::working_copy::RecreatedBranch::RecreatedFrom(
                    "feat/restart".to_string(),
                ),
                live: crate::working_copy::RunningTabs::default(),
                pending_ids: std::collections::HashSet::new(),
                tabs: vec![(slot, ProviderKind::new("mytool"))],
                forced: false,
                grace_seconds: 5,
                stopped: std::collections::HashSet::new(),
                agent_deleted: false,
                report: crate::working_copy::TabRestartReport::default(),
                dispatched: false,
                launching: HashMap::new(),
                resuming: HashMap::new(),
            });
        let entries: Vec<(String, Option<String>, bool)> = without_mytool(&engine)
            .into_iter()
            .map(|entry| (entry.name, entry.renamed_from, entry.is_new))
            .collect();
        let rows = engine.agents_changed_by_provider_save(&entries);
        assert_eq!(
            rows.len(),
            1,
            "the restart would start mytool, so the save changes agent s1"
        );
    }
}
