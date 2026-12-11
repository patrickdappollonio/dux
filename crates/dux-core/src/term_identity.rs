//! The environment dux sets and removes so an embedded agent sees a useful, honest
//! terminal identity: the host terminal on the TUI, a forced ghostty on the server.

use serde::{Deserialize, Serialize};

/// How dux resolves the terminal identity presented to an agent; stored in config
/// as a lowercase string and read through [`crate::config_effective::effective_terminal_identity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TerminalIdentityMode {
    /// Mirror on the TUI, ghostty on the headless server. The default.
    #[default]
    Auto,
    /// Mirror the real host terminal, seeing through tmux.
    Mirror,
    /// Force a ghostty identity.
    Ghostty,
    /// Force a kitty identity.
    Kitty,
    /// Force an iTerm2 identity.
    Iterm2,
    /// Change nothing: the agent inherits dux's own environment verbatim.
    None,
}

impl TerminalIdentityMode {
    /// Parse a config string into a mode, returning `None` for an unrecognized
    /// value so the caller can warn and fall back.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "mirror" => Some(Self::Mirror),
            "ghostty" => Some(Self::Ghostty),
            "kitty" => Some(Self::Kitty),
            "iterm2" => Some(Self::Iterm2),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// The config spelling.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Mirror => "mirror",
            Self::Ghostty => "ghostty",
            Self::Kitty => "kitty",
            Self::Iterm2 => "iterm2",
            Self::None => "none",
        }
    }
}

/// Which surface is spawning the agent. Decides how [`TerminalIdentityMode::Auto`]
/// resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    /// The terminal UI: a real host terminal exists to mirror.
    Tui,
    /// The headless web server: no host terminal, force an identity.
    WebHeadless,
}

/// The environment mutation applied to an agent's spawn: `remove` entries (a
/// trailing `*` marks a prefix family) first, then `set`, then the user's `[env]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalIdentity {
    /// Variables set, as name and value, after the removals.
    pub set: Vec<(String, String)>,
    /// Variables removed first; a trailing `*` marks a prefix family.
    pub remove: Vec<String>,
}

impl TerminalIdentity {
    fn empty() -> Self {
        Self::default()
    }
}

/// A snapshot of the identity-relevant environment dux inherited, built once from
/// `std::env` at engine construction; the resolver is a pure function of it.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool records whether one inherited environment variable is set"
)]
pub struct HostEnvProbe {
    /// `TMUX` is set and non-empty: dux itself is running inside tmux.
    pub tmux: bool,
    /// The inherited `TERM_PROGRAM` value, if any.
    pub(crate) term_program: Option<String>,
    /// The inherited `TERM_PROGRAM_VERSION` value, if any.
    pub(crate) term_program_version: Option<String>,
    /// `GHOSTTY_RESOURCES_DIR` is set: the outer terminal is ghostty.
    pub(crate) ghostty_resources_dir: bool,
    /// `KITTY_WINDOW_ID` is set: the outer terminal is kitty.
    pub(crate) kitty_window_id: bool,
    /// The inherited `LC_TERMINAL` value, if any (`iTerm2` for iTerm).
    pub(crate) lc_terminal: Option<String>,
    /// `ITERM_SESSION_ID` is set: the outer terminal is iTerm2.
    pub(crate) iterm_session_id: bool,
}

impl HostEnvProbe {
    /// Build the probe from the current process environment. This is the only
    /// `std::env` read; everything downstream is pure.
    pub fn from_env() -> Self {
        let non_empty = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let present = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
        Self {
            tmux: present("TMUX"),
            term_program: non_empty("TERM_PROGRAM"),
            term_program_version: non_empty("TERM_PROGRAM_VERSION"),
            ghostty_resources_dir: present("GHOSTTY_RESOURCES_DIR"),
            kitty_window_id: present("KITTY_WINDOW_ID"),
            lc_terminal: non_empty("LC_TERMINAL"),
            iterm_session_id: present("ITERM_SESSION_ID"),
        }
    }

    /// Whether dux is running under tmux: `TMUX` is set, or `TERM_PROGRAM` reports
    /// it. The engine exposes this as the one tmux predicate, `Engine::host_under_tmux`.
    pub(crate) fn under_tmux(&self) -> bool {
        self.tmux
            || self
                .term_program
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case("tmux"))
    }
}

/// The ghostty version presented in forced ghostty mode; cosmetic, since agents
/// key on `TERM_PROGRAM`, but pinned so the identity is stable.
pub(crate) const GHOSTTY_VERSION: &str = "1.1.3";
/// A pinned iTerm2 version presented in forced iterm2 mode. Cosmetic, see
/// [`GHOSTTY_VERSION`].
pub(crate) const ITERM2_VERSION: &str = "3.5.0";

/// Environment variables scrubbed before a forced identity is applied; a trailing
/// `*` is a prefix family, expanded against the real environment by the spawn path.
pub(crate) const IDENTITY_SCRUB_VARS: &[&str] = &[
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TMUX",
    "TMUX_PANE",
    "KITTY_*",
    "GHOSTTY_*",
    "ITERM_*",
    "LC_TERMINAL*",
    "WEZTERM_*",
    "ALACRITTY_*",
    "KONSOLE_VERSION",
    "VTE_VERSION",
    "WT_SESSION",
    "STY",
    "TERMINAL_EMULATOR",
];

/// Resolve the terminal identity to apply for a spawn. Pure: a function of the
/// requested mode, the spawning surface, and the inherited-env probe.
pub(crate) fn resolve_identity(
    mode: TerminalIdentityMode,
    surface: SurfaceKind,
    host_env: &HostEnvProbe,
) -> TerminalIdentity {
    let effective = match mode {
        TerminalIdentityMode::Auto => match surface {
            SurfaceKind::Tui => TerminalIdentityMode::Mirror,
            SurfaceKind::WebHeadless => TerminalIdentityMode::Ghostty,
        },
        other => other,
    };

    match effective {
        // Resolved above; `Auto` cannot reach here.
        TerminalIdentityMode::Auto | TerminalIdentityMode::None => TerminalIdentity::empty(),
        TerminalIdentityMode::Mirror => resolve_mirror(host_env),
        TerminalIdentityMode::Ghostty => forced_ghostty(host_env),
        TerminalIdentityMode::Kitty => forced_kitty(),
        TerminalIdentityMode::Iterm2 => forced_iterm2(),
    }
}

/// Mirror mode: change nothing unless dux runs under tmux, in which case present
/// the OUTER terminal's identity and strip the tmux markers.
fn resolve_mirror(host_env: &HostEnvProbe) -> TerminalIdentity {
    if !host_env.under_tmux() {
        // Not under tmux: the inherited env already IS the real terminal.
        return TerminalIdentity::empty();
    }

    // See through tmux to the outer terminal, in priority order.
    let mut set: Vec<(String, String)> = Vec::new();
    if host_env.ghostty_resources_dir {
        set.push(("TERM_PROGRAM".to_string(), "ghostty".to_string()));
        // Under tmux the only version var is tmux's own, wrong to present as
        // ghostty's, so it is omitted; agents key on TERM_PROGRAM, not the version.
    } else if host_env.kitty_window_id {
        // Claude's notification switch matches TERM_PROGRAM verbatim; TERM stays unset
        // because dux answers the agent's terminal queries, so kitty's terminfo is not needed.
        set.push(("TERM_PROGRAM".to_string(), "kitty".to_string()));
    } else if host_env
        .lc_terminal
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case("iTerm2"))
        || host_env.iterm_session_id
    {
        set.push(("TERM_PROGRAM".to_string(), "iTerm.app".to_string()));
        set.push(("LC_TERMINAL".to_string(), "iTerm2".to_string()));
    } else {
        // No recognizable outer marker: honest tmux, env left as-is so agents keep
        // emitting tmux-wrapped sequences, which dux forwards on unchanged.
        return TerminalIdentity::empty();
    }

    // In every see-through case, strip the tmux markers so the agent emits unwrapped
    // sequences; dux re-wraps them on forward.
    TerminalIdentity {
        set,
        remove: vec!["TMUX".to_string(), "TMUX_PANE".to_string()],
    }
}

fn scrub_list() -> Vec<String> {
    IDENTITY_SCRUB_VARS
        .iter()
        .map(std::string::ToString::to_string)
        .collect()
}

fn forced_ghostty(host_env: &HostEnvProbe) -> TerminalIdentity {
    let mut set = vec![("TERM_PROGRAM".to_string(), "ghostty".to_string())];
    // Present a version: reuse the host's only when the host program is ghostty
    // itself; under tmux that version is tmux's own. Cosmetic either way.
    let version = host_env
        .term_program_version
        .clone()
        .filter(|_| {
            host_env
                .term_program
                .as_deref()
                .is_some_and(|program| program.eq_ignore_ascii_case("ghostty"))
        })
        .unwrap_or_else(|| GHOSTTY_VERSION.to_string());
    set.push(("TERM_PROGRAM_VERSION".to_string(), version));
    TerminalIdentity {
        set,
        remove: scrub_list(),
    }
}

fn forced_kitty() -> TerminalIdentity {
    TerminalIdentity {
        set: vec![
            ("TERM".to_string(), "xterm-kitty".to_string()),
            ("KITTY_WINDOW_ID".to_string(), "1".to_string()),
        ],
        remove: scrub_list(),
    }
}

fn forced_iterm2() -> TerminalIdentity {
    TerminalIdentity {
        set: vec![
            ("TERM_PROGRAM".to_string(), "iTerm.app".to_string()),
            (
                "TERM_PROGRAM_VERSION".to_string(),
                ITERM2_VERSION.to_string(),
            ),
            ("LC_TERMINAL".to_string(), "iTerm2".to_string()),
            (
                "LC_TERMINAL_VERSION".to_string(),
                ITERM2_VERSION.to_string(),
            ),
        ],
        remove: scrub_list(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_set(id: &TerminalIdentity, key: &str, value: &str) -> bool {
        id.set.iter().any(|(k, v)| k == key && v == value)
    }

    #[test]
    fn auto_resolves_per_surface() {
        // TUI auto == mirror; no tmux -> empty.
        let probe = HostEnvProbe::default();
        let tui = resolve_identity(TerminalIdentityMode::Auto, SurfaceKind::Tui, &probe);
        assert_eq!(tui, TerminalIdentity::empty());

        // Headless auto == ghostty.
        let web = resolve_identity(TerminalIdentityMode::Auto, SurfaceKind::WebHeadless, &probe);
        assert!(has_set(&web, "TERM_PROGRAM", "ghostty"));
        assert!(web.remove.contains(&"TMUX".to_string()));
    }

    #[test]
    fn none_is_empty_on_both_surfaces() {
        let probe = HostEnvProbe {
            tmux: true,
            kitty_window_id: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_identity(TerminalIdentityMode::None, SurfaceKind::Tui, &probe),
            TerminalIdentity::empty()
        );
        assert_eq!(
            resolve_identity(TerminalIdentityMode::None, SurfaceKind::WebHeadless, &probe),
            TerminalIdentity::empty()
        );
    }

    #[test]
    fn mirror_empty_without_tmux() {
        let probe = HostEnvProbe {
            kitty_window_id: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_identity(TerminalIdentityMode::Mirror, SurfaceKind::Tui, &probe),
            TerminalIdentity::empty()
        );
    }

    #[test]
    fn mirror_sees_through_tmux_to_kitty() {
        let probe = HostEnvProbe {
            tmux: true,
            term_program: Some("tmux".to_string()),
            kitty_window_id: true,
            ..Default::default()
        };
        let id = resolve_identity(TerminalIdentityMode::Mirror, SurfaceKind::Tui, &probe);
        assert!(has_set(&id, "TERM_PROGRAM", "kitty"));
        assert!(id.remove.contains(&"TMUX".to_string()));
        assert!(id.remove.contains(&"TMUX_PANE".to_string()));
        // Deliberately does not pin TERM.
        assert!(!id.set.iter().any(|(k, _)| k == "TERM"));
    }

    #[test]
    fn mirror_sees_through_tmux_to_ghostty() {
        let probe = HostEnvProbe {
            tmux: true,
            ghostty_resources_dir: true,
            ..Default::default()
        };
        let id = resolve_identity(TerminalIdentityMode::Mirror, SurfaceKind::Tui, &probe);
        assert!(has_set(&id, "TERM_PROGRAM", "ghostty"));
        assert!(id.remove.contains(&"TMUX".to_string()));
    }

    #[test]
    fn mirror_sees_through_tmux_to_iterm() {
        let probe = HostEnvProbe {
            tmux: true,
            lc_terminal: Some("iTerm2".to_string()),
            ..Default::default()
        };
        let id = resolve_identity(TerminalIdentityMode::Mirror, SurfaceKind::Tui, &probe);
        assert!(has_set(&id, "TERM_PROGRAM", "iTerm.app"));
        assert!(has_set(&id, "LC_TERMINAL", "iTerm2"));
        assert!(id.remove.contains(&"TMUX".to_string()));
    }

    #[test]
    fn mirror_honest_tmux_when_no_marker() {
        // Under tmux but no recognizable outer terminal: leave env as-is, keep TMUX.
        let probe = HostEnvProbe {
            tmux: true,
            ..Default::default()
        };
        let id = resolve_identity(TerminalIdentityMode::Mirror, SurfaceKind::Tui, &probe);
        assert_eq!(id, TerminalIdentity::empty());
    }

    #[test]
    fn ghostty_forced_scrubs_then_sets() {
        let probe = HostEnvProbe::default();
        let id = resolve_identity(TerminalIdentityMode::Ghostty, SurfaceKind::Tui, &probe);
        assert!(has_set(&id, "TERM_PROGRAM", "ghostty"));
        assert!(has_set(&id, "TERM_PROGRAM_VERSION", GHOSTTY_VERSION));
        assert!(id.remove.contains(&"TMUX".to_string()));
        assert!(id.remove.contains(&"KITTY_*".to_string()));
    }

    /// Forced ghostty reuses the inherited version only when the host program is
    /// ghostty itself; under tmux that version is tmux's own, never ghostty's.
    #[test]
    fn forced_ghostty_passes_on_a_version_only_from_ghostty_itself() {
        let mut probe = HostEnvProbe {
            tmux: true,
            term_program: Some("tmux".to_string()),
            term_program_version: Some("3.5a".to_string()),
            ghostty_resources_dir: true,
            ..HostEnvProbe::default()
        };
        let id = resolve_identity(
            TerminalIdentityMode::Ghostty,
            SurfaceKind::WebHeadless,
            &probe,
        );
        assert!(has_set(&id, "TERM_PROGRAM_VERSION", GHOSTTY_VERSION));
        assert!(!has_set(&id, "TERM_PROGRAM_VERSION", "3.5a"));

        probe.term_program = Some("ghostty".to_string());
        let id = resolve_identity(
            TerminalIdentityMode::Ghostty,
            SurfaceKind::WebHeadless,
            &probe,
        );
        assert!(
            has_set(&id, "TERM_PROGRAM_VERSION", "3.5a"),
            "a ghostty host's own version is passed on"
        );
    }

    #[test]
    fn kitty_forced_sets_term_and_window_id() {
        let id = resolve_identity(
            TerminalIdentityMode::Kitty,
            SurfaceKind::WebHeadless,
            &HostEnvProbe::default(),
        );
        assert!(has_set(&id, "TERM", "xterm-kitty"));
        assert!(has_set(&id, "KITTY_WINDOW_ID", "1"));
        assert!(id.remove.contains(&"GHOSTTY_*".to_string()));
    }

    #[test]
    fn iterm2_forced_sets_full_identity() {
        let id = resolve_identity(
            TerminalIdentityMode::Iterm2,
            SurfaceKind::Tui,
            &HostEnvProbe::default(),
        );
        assert!(has_set(&id, "TERM_PROGRAM", "iTerm.app"));
        assert!(has_set(&id, "TERM_PROGRAM_VERSION", ITERM2_VERSION));
        assert!(has_set(&id, "LC_TERMINAL", "iTerm2"));
        assert!(has_set(&id, "LC_TERMINAL_VERSION", ITERM2_VERSION));
    }

    #[test]
    fn scrub_list_contains_tmux() {
        assert!(IDENTITY_SCRUB_VARS.contains(&"TMUX"));
    }

    #[test]
    fn mode_parse_roundtrip() {
        assert_eq!(
            TerminalIdentityMode::parse("MIRROR"),
            Some(TerminalIdentityMode::Mirror)
        );
        assert_eq!(TerminalIdentityMode::parse("nope"), None);
        assert_eq!(
            crate::config_effective::effective_terminal_identity("nonsense"),
            TerminalIdentityMode::Auto
        );
    }
}
