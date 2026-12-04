//! A configured provider: the CLI command dux runs in a PTY for an agent, with
//! its launch settings.

use crate::config::ProviderCommandConfig;

/// A config-driven provider wrapping a CLI command and its launch configuration.
#[derive(Debug)]
pub struct GenericProvider {
    /// The provider's name.
    pub name: String,
    /// Its command and launch settings.
    pub config: ProviderCommandConfig,
}

impl GenericProvider {
    /// The program dux runs for it.
    pub fn command(&self) -> &str {
        &self.config.command
    }
}

/// Create a [`GenericProvider`] from a provider name and its config.
pub fn create_provider(name: &str, config: ProviderCommandConfig) -> GenericProvider {
    GenericProvider {
        name: name.to_string(),
        config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_provider_exposes_command() {
        let config = ProviderCommandConfig {
            command: "echo".to_string(),
            ..Default::default()
        };
        let prov = create_provider("custom", config);
        assert_eq!(prov.name, "custom");
        assert_eq!(prov.command(), "echo");
    }
}

/// The one refusal every surface gives for a provider name that has no
/// `[providers]` block, so a palette command, a web route and a toast agree.
pub fn provider_not_configured(provider: &str) -> String {
    format!("Provider \"{provider}\" is not configured. Pick one of the configured providers.")
}

/// What is starting when a missing provider falls back on launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingProviderStartSubject<'a> {
    /// An agent or its first tab.
    Agent(&'a str),
    /// An extra tab on an agent.
    Tab(&'a str),
}

/// Warning when `[defaults] provider` names an unconfigured provider.
pub fn missing_default_provider_notice(
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    let trimmed = missing.trim();
    if trimmed.is_empty() {
        crate::status_text![
            "The default provider is empty; using ",
            n(fallback),
            " instead. Set a configured default provider in your config."
        ]
    } else {
        crate::status_text![
            "Default provider ",
            n(trimmed),
            " is not configured; using ",
            n(fallback),
            " instead. Add it back to your config or choose a configured default provider."
        ]
    }
}

/// Warning when a project's explicit default provider is not configured.
pub fn missing_project_provider_notice(
    project_name: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Project ",
        q(project_name),
        " names provider ",
        n(missing),
        ", which is not configured; using ",
        n(fallback),
        " instead. Change the project's default provider or add ",
        n(missing),
        " back to your config."
    ]
}

/// Warning when an agent's provider is not configured on load or reload.
pub fn missing_agent_provider_notice(
    agent_label: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Agent ",
        q(agent_label),
        " names provider ",
        n(missing),
        ", which is not configured; using ",
        n(fallback),
        " instead. Change the agent's provider or add ",
        n(missing),
        " back to your config."
    ]
}

/// Warning when an extra tab's provider is not configured on load or reload.
pub fn missing_tab_provider_notice(
    agent_label: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "A tab on agent ",
        q(agent_label),
        " names provider ",
        n(missing),
        ", which is not configured; using ",
        n(fallback),
        " instead. Change the tab's provider or add ",
        n(missing),
        " back to your config."
    ]
}

/// Warning when starting an agent or tab whose provider is not configured.
pub fn missing_provider_start_notice(
    subject: MissingProviderStartSubject<'_>,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    match subject {
        MissingProviderStartSubject::Agent(agent_label) => crate::status_text![
            "Provider ",
            n(missing),
            " is not configured for agent ",
            q(agent_label),
            "; starting with ",
            n(fallback),
            " instead. Change the agent's provider or add ",
            n(missing),
            " back to your config."
        ],
        MissingProviderStartSubject::Tab(agent_label) => crate::status_text![
            "Provider ",
            n(missing),
            " is not configured for this tab on agent ",
            q(agent_label),
            "; starting with ",
            n(fallback),
            " instead. Change the tab's provider or add ",
            n(missing),
            " back to your config."
        ],
    }
}

/// Short clause for a missing default provider in a multi-item warning.
pub fn missing_default_provider_clause(
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    let trimmed = missing.trim();
    if trimmed.is_empty() {
        crate::status_text!["The default provider is empty (using ", n(fallback), ")"]
    } else {
        crate::status_text![
            "Default provider ",
            n(trimmed),
            " is not configured (using ",
            n(fallback),
            ")"
        ]
    }
}

/// Short clause for a project's missing default provider in a multi-item warning.
pub fn missing_project_provider_clause(
    project_name: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Project ",
        q(project_name),
        " names ",
        n(missing),
        " (using ",
        n(fallback),
        ")"
    ]
}

/// Short clause for an agent's missing provider in a multi-item warning.
pub fn missing_agent_provider_clause(
    agent_label: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "Agent ",
        q(agent_label),
        " names ",
        n(missing),
        " (using ",
        n(fallback),
        ")"
    ]
}

/// Short clause for an extra tab's missing provider in a multi-item warning.
pub fn missing_tab_provider_clause(
    agent_label: &str,
    missing: &str,
    fallback: &str,
) -> crate::status_text::StatusText {
    crate::status_text![
        "A tab on agent ",
        q(agent_label),
        " names ",
        n(missing),
        " (using ",
        n(fallback),
        ")"
    ]
}

/// Combined warning sentence when multiple missing providers are found in one pass.
pub fn missing_providers_summary_notice(
    clauses: Vec<crate::status_text::StatusText>,
) -> crate::status_text::StatusText {
    let mut out = crate::status_text::StatusText::new();
    for (idx, clause) in clauses.into_iter().enumerate() {
        if idx > 0 {
            out.push("; ");
        }
        out.push(clause);
    }
    out.push(". Change those providers or add them back to your config.");
    out
}

#[cfg(test)]
mod refusal_tests {
    use super::provider_not_configured;

    #[test]
    fn the_refusal_names_the_provider_and_the_way_forward() {
        assert_eq!(
            provider_not_configured("frobnicate"),
            "Provider \"frobnicate\" is not configured. Pick one of the configured providers."
        );
    }
}
