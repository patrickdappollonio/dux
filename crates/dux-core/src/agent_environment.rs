//! Which of dux's own environment variables an agent's CLI receives.
//!
//! An agent starts with the basics, the groups `[agent_environment]` switches on,
//! and the names its `passthrough` list gives. A variable held back is reported by
//! name, never by value.

use crate::config::{AgentEnvironmentConfig, ProviderCommandConfig};
use crate::conversation::KnownCli;

/// Variables every agent gets: the terminal identity, `DUX_HOME` and the usual
/// login environment. A trailing `*` marks a beginning.
const BASICS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PWD",
    "TMPDIR",
    "LANG",
    "LANGUAGE",
    "LC_*",
    "TZ",
    "TERM",
    "COLORTERM",
    "DUX_HOME",
];

const CONNECTION: &[&str] = &[
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

const DESKTOP: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_*",
    "DBUS_*",
    "BROWSER",
    "__CF*",
];

/// The variables a CLI reads for itself.
const fn own_variables(cli: KnownCli) -> &'static [&'static str] {
    match cli {
        KnownCli::Claude => &["ANTHROPIC_*", "CLAUDE_*"],
        KnownCli::Codex => &["OPENAI_*", "CODEX_*"],
        KnownCli::OpenCode => &["OPENCODE_*"],
        KnownCli::Copilot => &["COPILOT_*", "GH_TOKEN", "GITHUB_TOKEN", "GH_HOST"],
        KnownCli::Grok => &["GROK_*", "XAI_*"],
        KnownCli::Agy => &["AGY_*", "ANTIGRAVITY_*", "GEMINI_*"],
    }
}

fn matches_any(patterns: impl IntoIterator<Item = impl AsRef<str>>, name: &str) -> bool {
    patterns.into_iter().any(|pattern| {
        let pattern = pattern.as_ref();
        match pattern.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => pattern == name,
        }
    })
}

/// What one agent launch may inherit.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AgentEnvironment {
    groups: AgentEnvironmentConfig,
    cli: Option<KnownCli>,
}

impl AgentEnvironment {
    /// The rules for a launch of `provider` under `groups`. The CLI is the one the
    /// command's name or the provider's `cli` setting gives; nothing is run to find it.
    pub fn new(groups: &AgentEnvironmentConfig, provider: &ProviderCommandConfig) -> Self {
        Self {
            groups: groups.clone(),
            cli: crate::conversation::recognise::named_cli(
                &provider.command,
                provider.cli_setting(),
            ),
        }
    }

    /// Whether a variable called `name` reaches the CLI.
    pub fn allows(&self, name: &str) -> bool {
        let identity = crate::term_identity::IDENTITY_SCRUB_VARS;
        matches_any(BASICS, name)
            || matches_any(identity, name)
            || (self.groups.cli_variables
                && self
                    .cli
                    .is_some_and(|cli| matches_any(own_variables(cli), name)))
            || (self.groups.connection && matches_any(CONNECTION, name))
            || (self.groups.desktop && matches_any(DESKTOP, name))
            || matches_any(&self.groups.passthrough, name)
    }

    /// The names among `inherited` that do not reach the CLI, sorted and without repeats.
    pub fn held_back<'a>(&self, inherited: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut held: Vec<String> = inherited
            .into_iter()
            .filter(|name| !self.allows(name))
            .map(str::to_string)
            .collect();
        held.sort();
        held.dedup();
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(command: &str) -> ProviderCommandConfig {
        ProviderCommandConfig {
            command: command.to_string(),
            ..ProviderCommandConfig::default()
        }
    }

    fn env(groups: &AgentEnvironmentConfig, command: &str) -> AgentEnvironment {
        AgentEnvironment::new(groups, &provider(command))
    }

    fn off() -> AgentEnvironmentConfig {
        AgentEnvironmentConfig {
            cli_variables: false,
            connection: false,
            desktop: false,
            passthrough: Vec::new(),
        }
    }

    #[test]
    fn each_group_passes_its_variable_when_on_and_holds_it_back_when_off() {
        for (name, group) in [
            ("ANTHROPIC_API_KEY", "cli_variables"),
            ("HTTPS_PROXY", "connection"),
            ("WAYLAND_DISPLAY", "desktop"),
        ] {
            let mut on = off();
            match group {
                "cli_variables" => on.cli_variables = true,
                "connection" => on.connection = true,
                _ => on.desktop = true,
            }
            assert!(
                env(&on, "claude").allows(name),
                "{name} passes with {group}"
            );
            assert_eq!(
                env(&off(), "claude").held_back([name]),
                vec![name.to_string()],
                "{name} is held back without {group}"
            );
        }
    }

    #[test]
    fn a_clis_own_variables_reach_that_cli_only() {
        let groups = AgentEnvironmentConfig::default();
        assert!(env(&groups, "claude").allows("ANTHROPIC_API_KEY"));
        assert!(!env(&groups, "codex").allows("ANTHROPIC_API_KEY"));
        assert!(env(&groups, "codex").allows("OPENAI_API_KEY"));
        assert!(!env(&groups, "my-wrapper").allows("OPENAI_API_KEY"));
    }

    #[test]
    fn the_basics_pass_with_every_group_off_and_other_names_need_the_list() {
        let bare = env(&off(), "claude");
        for name in ["PATH", "HOME", "LC_ALL", "TERM", "TERM_PROGRAM", "DUX_HOME"] {
            assert!(bare.allows(name), "{name}");
        }
        assert!(!bare.allows("AWS_SECRET_ACCESS_KEY"));
        let listed = AgentEnvironmentConfig {
            passthrough: vec!["AWS_*".to_string(), "EXACT".to_string()],
            ..off()
        };
        let listed = env(&listed, "claude");
        assert!(listed.allows("AWS_SECRET_ACCESS_KEY"));
        assert!(listed.allows("EXACT"));
        assert!(!listed.allows("EXACTLY"));
        let all = AgentEnvironmentConfig {
            passthrough: vec!["*".to_string()],
            ..off()
        };
        assert!(env(&all, "claude").allows("ANYTHING"));
    }
}
