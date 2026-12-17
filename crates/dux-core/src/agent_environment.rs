//! Which of dux's own environment variables an agent's CLI receives.
//!
//! An agent starts with the basics, the groups `[agent_environment]` switches on and
//! its `passthrough` names. A held-back variable is reported by name, never by value, in
//! sentences pinned by `tests/fixtures/prose_cross_language.json`.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use crate::config::{AgentEnvironmentConfig, ProviderCommandConfig};
use crate::known_cli::KnownCli;
use crate::prose::Prose;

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
    "XDG_*",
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
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "GIT_SSL_CAINFO",
];

const DESKTOP: &[&str] = &[
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_*",
    "BROWSER",
    "__CF*",
];

/// The variables of its own each CLI gets from dux's environment; a trailing `*`
/// marks a beginning.
const OWN_VARIABLES: &[(KnownCli, &[&str])] = &[
    (crate::known_cli::claude::CLI, &["ANTHROPIC_*", "CLAUDE_*"]),
    (crate::known_cli::codex::CLI, &["OPENAI_*", "CODEX_*"]),
    (crate::known_cli::opencode::CLI, &["OPENCODE_*"]),
    (
        crate::known_cli::copilot::CLI,
        &["COPILOT_*", "GH_TOKEN", "GITHUB_TOKEN", "GH_HOST"],
    ),
    (crate::known_cli::grok::CLI, &["GROK_*", "XAI_*"]),
    (
        crate::known_cli::agy::CLI,
        &["AGY_*", "ANTIGRAVITY_*", "GEMINI_*"],
    ),
];

fn own_variables(cli: KnownCli) -> &'static [&'static str] {
    OWN_VARIABLES
        .iter()
        .find(|(known, _)| *known == cli)
        .map_or(&[], |(_, names)| names)
}

/// Names a shell sets for itself, held back like any other but left out of the
/// list dux shows, where they would only be noise.
const UNREPORTED: &[&str] = &["_", "SHLVL", "OLDPWD"];

/// Whether `name` is one of `patterns`, compared byte for byte so a name that is
/// not valid UTF-8 is judged like any other.
fn matches_any(patterns: impl IntoIterator<Item = impl AsRef<str>>, name: &OsStr) -> bool {
    let name = name.as_bytes();
    patterns.into_iter().any(|pattern| {
        let pattern = pattern.as_ref();
        match pattern.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix.as_bytes()),
            None => pattern.as_bytes() == name,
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
        Self::for_command(groups, &provider.command, provider.cli_setting())
    }

    /// [`Self::new`] for a provider known by its `command` and `cli` setting alone.
    pub fn for_command(groups: &AgentEnvironmentConfig, command: &str, cli: Option<&str>) -> Self {
        Self {
            groups: groups.clone(),
            cli: crate::conversation::recognise::named_cli(command, cli),
        }
    }

    /// Whether a variable called `name` reaches the CLI.
    pub fn allows(&self, name: impl AsRef<OsStr>) -> bool {
        let name = name.as_ref();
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

    /// The names among `inherited` that do not reach the CLI.
    pub fn held_back<'a>(&self, inherited: impl IntoIterator<Item = &'a OsStr>) -> Vec<&'a OsStr> {
        inherited
            .into_iter()
            .filter(|name| !self.allows(name))
            .collect()
    }
}

/// The held-back names dux shows, sorted and without repeats: every name in
/// `held` but those a shell sets for itself.
pub(crate) fn shown_names(held: &[&OsStr]) -> Vec<String> {
    let mut shown: Vec<String> = held
        .iter()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !UNREPORTED.contains(&name.as_str()))
        .collect();
    shown.sort();
    shown.dedup();
    shown
}

/// What the held-back list says when none of the agent's tabs is running.
pub fn nothing_running_prose() -> Prose {
    Prose::new().text(
        "No tab of this agent is running, so nothing is held back right now. Start a tab to see \
         what dux left out of its environment.",
    )
}

/// The names dux held back from the running tab called `tab`, as prose names a
/// tab, or that it held back nothing.
pub fn held_back_from_tab_prose(tab: &str, held: &[String]) -> Prose {
    if held.is_empty() {
        return Prose::new()
            .text("Nothing was held back from ")
            .name(tab)
            .text(".");
    }
    let count = match held.len() {
        1 => "1 variable".to_string(),
        n => format!("{n} variables"),
    };
    let mut prose = Prose::new()
        .text(format!("dux held back {count} from "))
        .name(tab)
        .text(": ");
    prose.push_names(&held.iter().map(String::as_str).collect::<Vec<_>>());
    prose.text(".")
}

/// How to let a held-back variable through.
pub fn pass_one_on_prose() -> Prose {
    Prose::new()
        .text("To pass one on, list its name in ")
        .name("passthrough")
        .text(" under ")
        .name("[agent_environment]")
        .text(" in ")
        .name("config.toml")
        .text(", then reopen the tab.")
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
            ("REQUESTS_CA_BUNDLE", "connection"),
            ("CURL_CA_BUNDLE", "connection"),
            ("GIT_SSL_CAINFO", "connection"),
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
                env(&off(), "claude").held_back([OsStr::new(name)]),
                [OsStr::new(name)],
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
        for name in [
            "PATH",
            "HOME",
            "LC_ALL",
            "TERM",
            "TERM_PROGRAM",
            "DUX_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_CONFIG_HOME",
        ] {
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

    #[test]
    fn a_name_that_is_not_utf8_is_judged_by_its_bytes() {
        let name = OsStr::from_bytes(b"AWS_\xff");
        assert_eq!(env(&off(), "claude").held_back([name]), [name]);
        let listed = AgentEnvironmentConfig {
            passthrough: vec!["AWS_*".to_string()],
            ..off()
        };
        assert!(env(&listed, "claude").allows(name));
    }

    #[test]
    fn the_names_a_shell_sets_for_itself_are_held_back_but_not_shown() {
        let inherited = ["_", "SHLVL", "OLDPWD", "AWS_SECRET", "AWS_SECRET"].map(OsStr::new);
        let held = env(&off(), "claude").held_back(inherited);
        assert_eq!(held.len(), 5, "all of them stay out of the launch");
        assert_eq!(shown_names(&held), ["AWS_SECRET"]);
    }
}
