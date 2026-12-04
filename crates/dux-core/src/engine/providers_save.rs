//! Whole-set save for `[providers.*]` and `[defaults] provider`: validation,
//! version check, eager config persistence, and in-memory adoption.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use crate::config::{
    ProviderCommandConfig, WebDragDropPaste, default_provider_commands, is_built_in_provider,
    is_valid_provider_name, shipped_provider_config,
};
use crate::wire::{
    StaleSet, WireProviderEntry, WireProviderSettings, WireStatus, providers_version,
};

use super::Engine;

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

impl Engine {
    /// Validate and save the whole provider set (and optional default provider)
    /// to `config.toml` and adopt it into memory.
    pub(crate) fn save_providers_wire(
        &mut self,
        entries: Vec<WireProviderEntry>,
        default_provider: Option<String>,
        version: Option<String>,
    ) -> anyhow::Result<WireStatus> {
        if self.reloading {
            anyhow::bail!(
                "Configuration is reloading right now, so providers were not saved. \
                 Wait for the reload to finish and try again."
            );
        }
        if version
            .as_deref()
            .is_some_and(|read| read != providers_version(&self.config))
        {
            return Err(StaleSet::Providers.into());
        }

        let mut new_names: HashSet<&str> = HashSet::with_capacity(entries.len());
        let mut renamed_from_map: HashMap<&str, &str> = HashMap::new();

        for entry in &entries {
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
                if !self.config.providers.commands.contains_key(old) {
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
            }
        }

        for (built_in, _) in default_provider_commands() {
            if !new_names.contains(built_in) {
                anyhow::bail!(
                    "Built-in provider \"{built_in}\" cannot be removed. Keep \"{built_in}\" \
                     in the list; you can edit its settings or put back its shipped values."
                );
            }
        }

        let deleted: Vec<String> = self
            .config
            .providers
            .commands
            .keys()
            .filter(|old| {
                !renamed_from_map.contains_key(old.as_str()) && !new_names.contains(old.as_str())
            })
            .cloned()
            .collect();
        let deleted_set: HashSet<&str> = deleted.iter().map(String::as_str).collect();

        let current_default = self.config.default_provider();
        let next_default = match default_provider {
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
                wanted
            }
            None => {
                if let Some(renamed_to) = renamed_from_map.get(current_default.as_str()) {
                    (*renamed_to).to_string()
                } else if deleted_set.contains(current_default.as_str()) {
                    anyhow::bail!(
                        "Provider \"{}\" is the default for new agents and cannot be removed \
                         without picking a new default. Choose another provider as the default \
                         for new agents and try again.",
                        current_default.as_str()
                    );
                } else {
                    current_default.as_str().to_string()
                }
            }
        };

        let mut new_commands = IndexMap::with_capacity(entries.len());
        for entry in &entries {
            let source_name = entry
                .renamed_from
                .as_deref()
                .filter(|old| *old != entry.name.as_str())
                .or_else(|| {
                    (!renamed_from_map.contains_key(entry.name.as_str()))
                        .then_some(entry.name.as_str())
                });
            let existing = source_name.and_then(|name| self.config.providers.commands.get(name));
            let cfg = build_provider_config(&entry.name, &entry.settings, existing)?;
            new_commands.insert(entry.name.clone(), cfg);
        }

        let mut candidate = self.config.clone();
        candidate.providers.commands = new_commands;
        candidate.defaults.provider = next_default;

        if candidate == self.config && deleted.is_empty() && renamed_from_map.is_empty() {
            return Ok(WireStatus::new("info", "Provider settings unchanged."));
        }

        self.config_writer
            .save_eager(candidate.clone())
            .map_err(|err| anyhow::anyhow!("saving to config failed: {err}"))?;
        self.config = candidate;
        self.refresh_project_defaults();
        Ok(WireStatus::new("info", "Saved provider settings."))
    }
}
