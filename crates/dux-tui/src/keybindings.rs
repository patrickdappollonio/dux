use crokey::{KeyCombination, KeyCombinationFormat, key};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(crate) use dux_core::action::Action;

/// Where a binding's key combo is matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BindingScope {
    Global,
    Left,
    Center,
    Files,
    Interactive,
    Resize,
    Palette,
    Browser,
    RuntimeKill,
    StartupCommandLogs,
    MacroList,
    /// The Pull requests modal. Its handler asks this scope first and then
    /// `Palette`, the shared picker vocabulary (move, confirm, close).
    PullRequestList,
    /// The "New agent in project" chooser. A scope of its own rather than a
    /// share of `Palette`, which every picker resolves through: an action put
    /// there would arm its key inside all of them.
    ProjectChooser,
    Dialog,
    CommitInput,
    Help,
    /// The `start-web-server` flip's status screen, whose log scrolls. Its own
    /// return and quit keys (`q`/`Esc`, `Ctrl-c`) are answered before the
    /// bindings are consulted, so a scroll binding on one of them never fires
    /// there and is never advertised there.
    ServerScreen,
}

impl BindingScope {
    /// All scope variants, for iteration in diagnostics.
    pub(crate) const ALL: &[BindingScope] = &[
        Self::Global,
        Self::Left,
        Self::Center,
        Self::Files,
        Self::Interactive,
        Self::Resize,
        Self::Palette,
        Self::Browser,
        Self::RuntimeKill,
        Self::StartupCommandLogs,
        Self::MacroList,
        Self::PullRequestList,
        Self::ProjectChooser,
        Self::Dialog,
        Self::CommitInput,
        Self::Help,
        Self::ServerScreen,
    ];

    /// Human-readable scope name for error messages and diagnostics.
    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Left => "Projects pane",
            Self::Center => "Agent pane",
            Self::Files => "Files pane",
            Self::Interactive => "Interactive mode",
            Self::Resize => "Resize mode",
            Self::Palette => "Command palette",
            Self::Browser => "Project browser",
            Self::RuntimeKill => "Kill running modal",
            Self::StartupCommandLogs => "Startup command logs modal",
            Self::MacroList => "Text macros list",
            Self::PullRequestList => "Pull requests modal",
            Self::ProjectChooser => "Project chooser",
            Self::Dialog => "Dialog",
            Self::CommitInput => "Commit input",
            Self::Help => "Help overlay",
            Self::ServerScreen => SERVER_SCREEN_HELP_SECTION,
        }
    }
}

/// Where a binding's hint appears in the status bar cheatsheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HintContext {
    LeftProject,
    LeftSession,
    LeftTerminal,
    Center,
    Files,
    CommitInput,
}

pub(crate) struct HelpEntry {
    pub section: &'static str,
    pub description: &'static str,
}

/// Static definition of a binding. Used as the template for generating default
/// config and for carrying metadata (scopes, help sections, hint contexts). Key
/// combos and display labels are resolved at runtime from the config file via
/// [`RuntimeBindings`]. Palette command names and descriptions live in the
/// surface-aware core registry ([`dux_core::palette`]); the runtime palette
/// listing joins them to bindings by [`Action`].
pub(crate) struct BindingDef {
    pub action: Action,
    pub default_keys: &'static [KeyCombination],
    pub scopes: &'static [BindingScope],
    pub help: Option<HelpEntry>,
    pub hint_contexts: &'static [(HintContext, &'static str)],
}

// ── Keybinding resolution semantics ──────────────────────────────────────
//
// Declaration order within each scope determines:
//   - hint display order in the status bar cheatsheet
//   - help entry order within each help section
//   - which action wins when one key is bound twice in a scope (first match)
// Pane bindings come first so their hints precede the global hints appended
// at the end of every context.
//
// Key matching (see `lookup()`):
//   - A binding with no modifiers matches only events with no modifiers:
//     `d` never fires on Ctrl+d.
//   - A binding with modifiers matches events carrying at least those
//     modifiers (subset match).
//
// Case:
//   - `crokey::parse()` lowercases its input, so run `normalize_key_string()`
//     first to rewrite "P" into "shift-p" (crokey convention).
//   - `crokey::normalized()` canonicalizes case:
//       Char('P') + no mods  →  Char('P') + SHIFT
//       Char('p') + SHIFT    →  Char('P') + SHIFT
//     so `p` and `shift-p` coexist as distinct bindings in one scope.
//
// `detect_conflicts()` runs at startup and rejects configs binding one
// normalized key to two actions in overlapping scopes.
pub(crate) const BINDING_DEFS: &[BindingDef] = &[
    // ── Navigation (Left / Files / Palette / Browser) ─────────────
    BindingDef {
        action: Action::MoveDown,
        default_keys: &[key!(j), key!(Down)],
        scopes: &[
            BindingScope::Left,
            BindingScope::Files,
            BindingScope::Palette,
            BindingScope::Browser,
            BindingScope::RuntimeKill,
            BindingScope::StartupCommandLogs,
            BindingScope::PullRequestList,
            BindingScope::Help,
        ],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Move through projects and sessions",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Move"),
            (HintContext::LeftSession, "Move"),
            (HintContext::LeftTerminal, "Move"),
            (HintContext::Files, "Move"),
        ],
    },
    BindingDef {
        action: Action::MoveUp,
        default_keys: &[key!(k), key!(Up)],
        scopes: &[
            BindingScope::Left,
            BindingScope::Files,
            BindingScope::Palette,
            BindingScope::Browser,
            BindingScope::RuntimeKill,
            BindingScope::StartupCommandLogs,
            BindingScope::PullRequestList,
            BindingScope::Help,
        ],
        help: None, // covered by MoveDown's combined label
        hint_contexts: &[],
    },
    // ── Projects pane ─────────────────────────────────────────────
    BindingDef {
        action: Action::ToggleProject,
        default_keys: &[key!(space)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Collapse/expand project",
        }),
        hint_contexts: &[(HintContext::LeftProject, "Toggle")],
    },
    BindingDef {
        action: Action::NewAgent,
        default_keys: &[key!(n)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "New agent session (creates worktree)",
        }),
        hint_contexts: &[(HintContext::LeftProject, "New agent")],
    },
    BindingDef {
        // Two keys across both scopes as a flat cross product: the chooser's
        // search row types printable keys once engaged, so the bare letter is
        // the pane-and-idle-list key and the chord is the one that still
        // reaches dux while a filter is being typed.
        action: Action::NewStandaloneAgent,
        default_keys: &[key!(s), key!(ctrl - s)],
        scopes: &[BindingScope::Left, BindingScope::ProjectChooser],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Start a standalone agent in a folder you choose",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Standalone"),
            (HintContext::LeftSession, "Standalone"),
            // The terminals subsection is still the agents pane, and creating
            // an agent needs nothing selected, so the key works and is named
            // there too.
            (HintContext::LeftTerminal, "Standalone"),
        ],
    },
    BindingDef {
        action: Action::NewAgentFromPr,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::NewAgentFromWorktree,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: opens the project list, then the picked project's
        // action list. No default key.
        action: Action::ManageProjects,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: opens the project chooser, then the worktree manager
        // for the picked project. No default key.
        action: Action::ManageWorktrees,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Printable keys type the query in filter mode, so navigation falls
        // back to the arrows, which cross the agents/terminals boundary.
        action: Action::FilterAgents,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('/'),
            KeyModifiers::NONE,
        )],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Filter agents and terminals by name, branch, project, or folder",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Filter"),
            (HintContext::LeftSession, "Filter"),
        ],
    },
    BindingDef {
        action: Action::ForkAgent,
        default_keys: &[key!(f)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Fork selected agent into a fresh worktree",
        }),
        hint_contexts: &[(HintContext::LeftSession, "Fork")],
    },
    BindingDef {
        action: Action::ChangeAgentProvider,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ChangeDefaultProvider,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ChangeProjectDefaultProvider,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ChangeTheme,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ReloadConfig,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::StartWebServer,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // No default key: cloning is an occasional start-of-project act, and
        // the palette is where it lives.
        action: Action::CloneProject,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::StartBackgroundServer,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::StopBackgroundServer,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ViewServerLog,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // No default key: a tri-state a user changes when they move between
        // networks does not earn a chord, and the palette is where it lives.
        action: Action::SetTailscaleMode,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleProjectAutoReopenAgents,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleAgentAutoReopen,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ConfigureStartupCommand,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ConfigureGlobalEnv,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ConfigureProjectEnv,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RerunStartupCommandOnAgent,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ReadStartupCommandLogs,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::FocusAgent,
        default_keys: &[key!(enter)],
        scopes: &[BindingScope::Left, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Focus the selected agent and type into it (launches a dormant one)",
        }),
        hint_contexts: &[
            (HintContext::LeftSession, "Focus"),
            (HintContext::LeftTerminal, "Focus"),
            // With the center pane focused this key is TYPED into a live
            // agent (it is a typing-owned default) and launches a dormant
            // one, so the footer word is "Type", not "Interact".
            (HintContext::Center, "Type"),
        ],
    },
    BindingDef {
        action: Action::OpenProjectBrowser,
        default_keys: &[key!(a)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Open project browser",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Add project"),
            (HintContext::LeftSession, "Add project"),
        ],
    },
    BindingDef {
        action: Action::CopyPath,
        default_keys: &[key!(y)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Copy agent directory",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Copy path"),
            (HintContext::LeftSession, "Copy path"),
        ],
    },
    BindingDef {
        action: Action::OpenWorktreeInEditor,
        default_keys: &[key!(o)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Open selected agent's directory in the default editor",
        }),
        hint_contexts: &[(HintContext::LeftSession, "Open")],
    },
    BindingDef {
        action: Action::ChooseWorktreeEditor,
        default_keys: &[key!(shift - o)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Choose an editor and open the selected agent worktree",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RefreshProject,
        default_keys: &[key!(u)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Refresh checkout (git pull --ff-only)",
        }),
        hint_contexts: &[(HintContext::LeftProject, "Pull")],
    },
    BindingDef {
        action: Action::CheckoutProjectDefaultBranch,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ChangeProjectBaseBranch,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ReconnectAgent,
        default_keys: &[key!(r)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Restart agent CLI",
        }),
        hint_contexts: &[(HintContext::Center, "Reconnect")],
    },
    BindingDef {
        action: Action::ShowTerminal,
        default_keys: &[key!(t)],
        scopes: &[BindingScope::Left, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Open/launch companion terminal",
        }),
        hint_contexts: &[
            (HintContext::LeftSession, "Terminal"),
            (HintContext::Center, "Terminal"),
        ],
    },
    BindingDef {
        action: Action::CycleTerminalLayout,
        default_keys: &[key!(ctrl - t)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Cycle the agent, the split with its terminal dock, and the dock alone",
        }),
        hint_contexts: &[(HintContext::Center, "Layout")],
    },
    // ── Agent tabs (Center-scope; never in fullscreen) ────────────
    // Only Ctrl chords are tab keys: the focused center pane
    // types into a live agent, so a plain arrow must reach it as a caret move
    // ([`center_typing_owns_key`]) rather than switch tabs.
    BindingDef {
        action: Action::NextTab,
        default_keys: &[key!(ctrl - Right)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Next tab (the next terminal while the dock has focus)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PrevTab,
        default_keys: &[key!(ctrl - Left)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Previous tab (the previous terminal while the dock has focus)",
        }),
        hint_contexts: &[],
    },
    // Tab numbers ship with a default key only where the chord reaches dux as
    // itself. A classic host sends Ctrl-digit in the legacy encoding: Ctrl-1
    // and Ctrl-9 as the bare digit, Ctrl-2 as NUL (Ctrl-Space), Ctrl-3 as ESC,
    // Ctrl-4 and Ctrl-5 as the bytes of Ctrl-\ and Ctrl-] (`normalize_ctrl_punct`
    // folds them, and the macro bar and remove-git-pane hold those), Ctrl-8 as
    // DEL (Backspace). Ctrl-6 and Ctrl-7 arrive as themselves. A host that
    // sends extended keys sends each Ctrl-digit as itself, but the defaults
    // must work on every host. The rest stay reachable through NextTab/PrevTab
    // or a rebind.
    BindingDef {
        action: Action::SelectTab1,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Focus tab by number (a dock terminal while the dock has focus)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab2,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab3,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab4,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab5,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab6,
        default_keys: &[key!(ctrl - 6)],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab7,
        default_keys: &[key!(ctrl - 7)],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab8,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SelectTab9,
        default_keys: &[],
        scopes: &[BindingScope::Center],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::NewTab,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::CloseTab,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::StopTab,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MakeTabFirst,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTabLeft,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTabRight,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::DeleteSession,
        default_keys: &[key!(ctrl - d)],
        scopes: &[BindingScope::Left, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Delete selected session/worktree (close the terminal with the dock or a terminal row focused)",
        }),
        hint_contexts: &[
            (HintContext::LeftSession, "Delete"),
            (HintContext::LeftTerminal, "Delete"),
            (HintContext::Center, "Delete"),
        ],
    },
    BindingDef {
        action: Action::CloseTerminal,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    // ── Agent pane ────────────────────────────────────────────────
    BindingDef {
        action: Action::InteractAgent,
        default_keys: &[key!(i)],
        scopes: &[BindingScope::Left],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Open the selected agent fullscreen (keys go straight to it)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        // Center scope: the chord also opens the bar over the
        // minimized typeable pane; being a chord, the typing bypass never
        // swallows it.
        action: Action::OpenMacroBar,
        default_keys: &[key!(ctrl - '\\')],
        scopes: &[BindingScope::Interactive, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Open the macro bar to send text macros (windowed or fullscreen)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::OpenCurrentPullRequest,
        default_keys: &[key!(p)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Open the pull request the band shows in the default browser",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        // A dux chord only while the agent pane is not taking typing: typed
        // at a live agent, windowed or fullscreen, it reaches the child, where
        // Ctrl-n is readline's next-history. One of the `LATE_DEFAULTS`.
        action: Action::NextPullRequest,
        default_keys: &[key!(ctrl - n)],
        scopes: &[BindingScope::Center],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Step the band to the agent's next pull request (not while typing to the agent)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: opens the Pull requests modal.
        action: Action::PullRequests,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // The fullscreen toggle: in Center scope it maximizes the focused agent
        // (launching a dormant tab fullscreen-seeking), in Interactive scope
        // its byte pattern minimizes, in Left scope it reopens fullscreen for a
        // live selected agent without launching a dormant one. The config
        // loader folds `exit_interactive` bindings into this action.
        action: Action::ToggleFullscreen,
        default_keys: &[key!(ctrl - g)],
        scopes: &[
            BindingScope::Interactive,
            BindingScope::Center,
            BindingScope::Left,
        ],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Toggle fullscreen for the focused agent or dock terminal (other keys go straight to it)",
        }),
        hint_contexts: &[(HintContext::Center, "Fullscreen")],
    },
    BindingDef {
        action: Action::ScrollPageUp,
        default_keys: &[key!(pageup)],
        scopes: &[
            BindingScope::Center,
            BindingScope::Interactive,
            BindingScope::Help,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Scroll up one page (forwarded when the app owns the screen)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ScrollPageDown,
        default_keys: &[key!(pagedown)],
        scopes: &[
            BindingScope::Center,
            BindingScope::Interactive,
            BindingScope::Help,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Agent pane",
            description: "Scroll down one page (forwarded when the app owns the screen)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ScrollLineUp,
        default_keys: &[key!(Up)],
        scopes: &[
            BindingScope::Interactive,
            BindingScope::Center,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Scrolling",
            description: "Scroll up one line (in a typing pane, only while scrolled back)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ScrollLineDown,
        default_keys: &[key!(Down), key!(space)],
        scopes: &[
            BindingScope::Interactive,
            BindingScope::Center,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Scrolling",
            description: "Scroll down one line (in a typing pane, only while scrolled back)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ScrollToBottom,
        default_keys: &[key!(q), key!(end)],
        scopes: &[
            BindingScope::Interactive,
            BindingScope::Center,
            BindingScope::Help,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Scrolling",
            description: "Exit scroll mode and jump to latest output",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ScrollToTop,
        default_keys: &[key!(home)],
        scopes: &[
            BindingScope::Interactive,
            BindingScope::Center,
            BindingScope::Help,
            BindingScope::ServerScreen,
        ],
        help: Some(HelpEntry {
            section: "Scrolling",
            description: "Jump to top of scrollback",
        }),
        hint_contexts: &[],
    },
    // ── Files pane (git staging) ──────────────────────────────────
    BindingDef {
        action: Action::OpenDiff,
        default_keys: &[key!(enter)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Open selected file diff, or expand or collapse a folder",
        }),
        hint_contexts: &[(HintContext::Files, "Diff")],
    },
    BindingDef {
        action: Action::StageUnstage,
        default_keys: &[key!(space)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Stage or unstage selected file or whole folder",
        }),
        hint_contexts: &[(HintContext::Files, "Stage/Unstage")],
    },
    BindingDef {
        action: Action::CommitChanges,
        default_keys: &[key!(c)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Commit staged changes",
        }),
        hint_contexts: &[(HintContext::Files, "Commit")],
    },
    BindingDef {
        action: Action::DiscardChanges,
        default_keys: &[key!(ctrl - d)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Discard changes to selected file, or delete an untracked folder",
        }),
        hint_contexts: &[(HintContext::Files, "Discard")],
    },
    BindingDef {
        action: Action::EngageCommitInput,
        default_keys: &[key!(i)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Write a commit message",
        }),
        hint_contexts: &[(HintContext::Files, "Commit msg")],
    },
    BindingDef {
        action: Action::PushToRemote,
        default_keys: &[key!(u)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Push to remote",
        }),
        hint_contexts: &[(HintContext::Files, "Push")],
    },
    BindingDef {
        action: Action::PullFromRemote,
        default_keys: &[key!(p)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Pull from remote",
        }),
        hint_contexts: &[(HintContext::Files, "Pull")],
    },
    BindingDef {
        action: Action::SearchFiles,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('/'),
            KeyModifiers::NONE,
        )],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Search changed files",
        }),
        hint_contexts: &[(HintContext::Files, "Search")],
    },
    BindingDef {
        action: Action::SearchNext,
        default_keys: &[key!(n)],
        scopes: &[BindingScope::Files],
        help: Some(HelpEntry {
            section: "Files pane",
            description: "Jump to next search match",
        }),
        hint_contexts: &[(HintContext::Files, "Next match")],
    },
    // ── Commit message editor ─────────────────────────────────────
    BindingDef {
        action: Action::ExitCommitInput,
        default_keys: &[key!(ctrl - g), key!(esc)],
        scopes: &[BindingScope::CommitInput],
        help: Some(HelpEntry {
            section: "Commit input",
            description: "Exit commit input",
        }),
        hint_contexts: &[(HintContext::CommitInput, "Exit")],
    },
    // ── Global ────────────────────────────────────────────────────
    // (placed after pane bindings so palette / help appear last in hints)
    BindingDef {
        action: Action::FocusNext,
        default_keys: &[key!(tab), key!(ctrl - o)],
        scopes: &[BindingScope::Global, BindingScope::RuntimeKill],
        help: Some(HelpEntry {
            section: "Global",
            description: "Focus next pane",
        }),
        hint_contexts: &[(HintContext::Center, "Next"), (HintContext::Files, "Next")],
    },
    BindingDef {
        action: Action::FocusPrev,
        default_keys: &[key!(shift - tab), key!(ctrl - y)],
        scopes: &[BindingScope::Global, BindingScope::RuntimeKill],
        help: Some(HelpEntry {
            section: "Global",
            description: "Focus previous pane",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::OpenPalette,
        default_keys: &[key!(ctrl - p)],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Open command palette",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Palette"),
            (HintContext::LeftSession, "Palette"),
            (HintContext::LeftTerminal, "Palette"),
            (HintContext::Center, "Palette"),
            (HintContext::Files, "Palette"),
        ],
    },
    BindingDef {
        action: Action::ToggleResizeMode,
        default_keys: &[key!(ctrl - w)],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Resize mode (h/l side panes)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleSidebar,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('['),
            KeyModifiers::NONE,
        )],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Toggle sidebar",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleGitPane,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char(']'),
            KeyModifiers::NONE,
        )],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Toggle git pane",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleHelp,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('?'),
            KeyModifiers::NONE,
        )],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Toggle help",
        }),
        hint_contexts: &[
            (HintContext::LeftProject, "Help"),
            (HintContext::LeftSession, "Help"),
            (HintContext::LeftTerminal, "Help"),
            (HintContext::Center, "Help"),
            (HintContext::Files, "Help"),
        ],
    },
    BindingDef {
        action: Action::ForceRedraw,
        default_keys: &[key!(ctrl - l)],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Force a full terminal redraw",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::Quit,
        default_keys: &[key!(q), key!(ctrl - c)],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Quit",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::CloseOverlay,
        default_keys: &[key!(esc)],
        scopes: &[
            BindingScope::Global,
            BindingScope::Palette,
            BindingScope::Browser,
            BindingScope::RuntimeKill,
            BindingScope::Dialog,
        ],
        help: Some(HelpEntry {
            section: "Global",
            description: "Close the current overlay or dialog",
        }),
        hint_contexts: &[],
    },
    // ── Resize mode ───────────────────────────────────────────────
    BindingDef {
        action: Action::ResizeGrow,
        default_keys: &[key!(l), key!(Right)],
        scopes: &[BindingScope::Resize],
        help: Some(HelpEntry {
            section: "Resize mode",
            description: "Grow the left pane width",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ResizeShrink,
        default_keys: &[key!(h), key!(Left)],
        scopes: &[BindingScope::Resize],
        help: Some(HelpEntry {
            section: "Resize mode",
            description: "Shrink the left pane width",
        }),
        hint_contexts: &[],
    },
    // ── Overlays and dialogs ──────────────────────────────────────
    BindingDef {
        action: Action::SearchToggle,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('/'),
            KeyModifiers::NONE,
        )],
        scopes: &[
            BindingScope::Browser,
            BindingScope::RuntimeKill,
            BindingScope::StartupCommandLogs,
            // The project chooser (`PickProject`) falls through to the Palette
            // scope for this shared vocabulary; the command palette itself
            // ignores plain chars, so `/` only reaches search-capable list
            // modals here.
            BindingScope::Palette,
        ],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Toggle search mode",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::GoToPath,
        default_keys: &[key!(g)],
        scopes: &[BindingScope::Browser],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Open path editor in the project browser",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ExitPathEditorOnProjectAdd,
        default_keys: &[key!(ctrl - g)],
        scopes: &[BindingScope::Browser],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Exit typed-path mode in the project browser",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::OpenEntry,
        default_keys: &[key!(enter), key!(Right), key!(l)],
        scopes: &[BindingScope::Browser],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Open or navigate into the selected entry",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::AddCurrentDir,
        default_keys: &[key!(o)],
        scopes: &[BindingScope::Browser],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Add the current directory as a project",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::OpenStartupCommandLogFile,
        default_keys: &[key!(o)],
        scopes: &[BindingScope::StartupCommandLogs],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Open selected startup command log file",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::OpenStartupCommandLogFolder,
        default_keys: &[KeyCombination::one_key(
            KeyCode::Char('O'),
            KeyModifiers::SHIFT,
        )],
        scopes: &[BindingScope::StartupCommandLogs],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Open selected startup command log folder",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::Confirm,
        default_keys: &[key!(enter)],
        scopes: &[
            BindingScope::Dialog,
            BindingScope::Palette,
            BindingScope::RuntimeKill,
        ],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Confirm the selected action",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleSelection,
        default_keys: &[
            key!(h),
            key!(l),
            key!(Left),
            key!(Right),
            key!(tab),
            key!(shift - tab),
        ],
        scopes: &[BindingScope::Dialog],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Toggle between options in a confirmation dialog",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleMarked,
        default_keys: &[key!(space)],
        scopes: &[BindingScope::RuntimeKill],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Toggle the hovered runtime selection",
        }),
        hint_contexts: &[],
    },
    // ── Palette-only (no direct keybinding) ────────────────────────
    BindingDef {
        action: Action::KillRunning,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ClearStatusLine,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::DetachAgent,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RecreateWorkingCopy,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    // Web-surface action, deliberately inert in the TUI (no key, no scope, no
    // help, no palette row): the web's app menu opens the Monaco config.toml
    // editor for it. The `BindingDef` stays because `config.rs` validates every
    // user `[keys]` action name against BINDING_DEFS, and dropping it would reject
    // an existing config that binds `edit_config`.
    BindingDef {
        action: Action::EditConfig,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    // Web-surface action, deliberately inert in the TUI (see `EditConfig`
    // above): the web's app menu opens the Preferences dialog for it.
    BindingDef {
        action: Action::RenameWebInstance,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    // Web-surface action, deliberately inert in the TUI (see `EditConfig`
    // above): highlight-to-copy is a browser-terminal behavior, exposed on the
    // web as the `ui.copy_on_select` Preferences row. That row writes through
    // the generic settings PATCH, but `WireCommand::ToggleCopyOnSelect` still
    // backs `POST /api/v1/ui/toggle-copy-on-select`.
    BindingDef {
        action: Action::ToggleCopyOnSelect,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::NewTerminal,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: opens the project chooser to spawn a project terminal.
        // No default key (like manage-projects).
        action: Action::NewProjectTerminal,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: opens a terminal owned by nothing, in the home
        // directory. No default key (like new-terminal-for-project).
        action: Action::NewStandaloneTerminal,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only, like the terminal commands around it.
        action: Action::NewTerminalRowTab,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::CloseTerminalRow,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RenameSession,
        default_keys: &[key!(e)],
        scopes: &[BindingScope::Left, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Rename the selected agent session",
        }),
        hint_contexts: &[
            (HintContext::LeftSession, "Rename"),
            (HintContext::Center, "Rename"),
        ],
    },
    BindingDef {
        action: Action::OpenAgentInfo,
        default_keys: &[],
        scopes: &[BindingScope::Left, BindingScope::Center],
        help: Some(HelpEntry {
            section: "Projects pane",
            description: "Show agent info (branch lineage, worktree, status)",
        }),
        hint_contexts: &[],
    },
    // The two first-load screens, on demand. Deliberately NO default keybinding:
    // they are read-once screens, so consuming a hotkey for either would be a bad
    // trade. The palette is how you reach them.
    BindingDef {
        action: Action::ShowWelcomeScreen,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ShowReleaseNotes,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::DeleteProject,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RemoveProject,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::SortAgents,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RemoveGitPane,
        default_keys: &[key!(ctrl - ']')],
        scopes: &[BindingScope::Global],
        help: Some(HelpEntry {
            section: "Global",
            description: "Remove or restore git pane",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::EditMacros,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::NewMacro,
        default_keys: &[key!(n)],
        scopes: &[BindingScope::MacroList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Macro list: create a new macro",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::DeleteMacro,
        default_keys: &[key!(d), key!(Delete)],
        scopes: &[BindingScope::MacroList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Macro list: delete the highlighted macro",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestsAttach,
        default_keys: &[key!(a)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: attach a pull request",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestHideOrDetach,
        default_keys: &[key!(h)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: hide, detach, or show again (the row decides)",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestsToggleHidden,
        default_keys: &[key!(s)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: show or hide the hidden ones",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestsToggleView,
        default_keys: &[key!(b)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: switch to the branches and back",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestsToggleSort,
        default_keys: &[key!(o)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: switch between automatic order and yours",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestMoveUp,
        default_keys: &[key!(shift - k)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: move the selected one up",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestMoveDown,
        default_keys: &[key!(shift - j)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: move the selected one down",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::PullRequestMoveTop,
        default_keys: &[key!(shift - t)],
        scopes: &[BindingScope::PullRequestList],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Pull requests: move the selected one to the top",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ClearTextField,
        default_keys: &[key!(ctrl - d)],
        scopes: &[BindingScope::Dialog, BindingScope::CommitInput],
        help: Some(HelpEntry {
            section: "Overlays",
            description: "Empty the focused full-text field",
        }),
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::DebugInput,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleDiffLineNumbers,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ResourceMonitor,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleGithubIntegration,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::RecheckGithub,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleAlwaysShowTabs,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleHideFinishedPrs,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleTabReachesAgent,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleNerdFontIcons,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ToggleRandomizedPetNameDefault,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::TogglePrBannerPosition,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::ForceReconnectAgent,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        // Palette-only: forces a changed-files recompute for the selected agent.
        // No default key.
        action: Action::RefreshChanges,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    // Manual reordering: palette-only (no default keys, no help section), the TUI
    // equivalent of the web's drag-to-reorder.
    BindingDef {
        action: Action::MoveAgentUp,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveAgentDown,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveAgentTop,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveAgentBottom,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTerminalUp,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTerminalDown,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTerminalTop,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
    BindingDef {
        action: Action::MoveTerminalBottom,
        default_keys: &[],
        scopes: &[],
        help: None,
        hint_contexts: &[],
    },
];

/// The help section, and the scope's display name, for the `start-web-server`
/// flip's status screen.
pub(crate) const SERVER_SCREEN_HELP_SECTION: &str = "Web server screen";

/// Whether a key reaches the server status screen's bindings: its own return
/// and quit keys are answered first, so a binding on one of them never fires
/// there. The one predicate the screen routes with and labels its hints with.
pub(crate) fn server_screen_reaches(key: KeyCombination) -> bool {
    let event: KeyEvent = key.into();
    let ctrl_c =
        event.code == KeyCode::Char('c') && event.modifiers.contains(KeyModifiers::CONTROL);
    let quit_or_back = matches!(event.code, KeyCode::Esc | KeyCode::Char('q' | 'Q'));
    !(ctrl_c || quit_or_back)
}

const HELP_SECTION_ORDER: &[&str] = &[
    "Global",
    "Projects pane",
    "Agent pane",
    "Files pane",
    "Commit input",
    "Resize mode",
    "Overlays",
];

/// Keys that a dialog's single-line text field owns, so the dialog's binding
/// lookup never sees them.
///
/// Plain characters type into the field and the horizontal arrows move its
/// caret (modified arrows too, which the field maps to word movement), so a
/// Dialog-scope binding may not claim them where a modal pairs a text field
/// with checkboxes; `Action::ToggleSelection`'s default `h`/`l`/`Left`/`Right`
/// otherwise would.
///
/// One predicate behind both halves: the input layer suppresses the lookup with
/// it (`app::input`) and the renderer picks the footer's key with it via
/// [`RuntimeBindings::label_for_text_field_dialog`], so a hint cannot name a
/// key the field swallows.
///
/// With `extended_keys` on, a character held with Super, Hyper or Meta is a
/// chord rather than typing, and is left to the bindings.
///
/// Accepts anything that converts into a [`KeyCombination`], so the input layer
/// can hand it a raw crossterm `KeyEvent` and the renderer a stored binding key.
pub(crate) fn text_field_owns_key(
    key: impl Into<KeyCombination>,
    extended_keys: ExtendedKeys,
) -> bool {
    let key: KeyCombination = key.into();
    let chord_modifiers = if extended_keys == ExtendedKeys::On {
        KeyModifiers::CONTROL | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META
    } else {
        KeyModifiers::CONTROL
    };
    match key.codes {
        crokey::OneToThree::One(KeyCode::Char(_)) => !key.modifiers.intersects(chord_modifiers),
        crokey::OneToThree::One(KeyCode::Left | KeyCode::Right) => true,
        _ => false,
    }
}

/// The one sentence every surface uses for the state `tab_reaches_agent` can
/// strand a user in: the option is on and the user's own `focus_next` and
/// `focus_prev` bindings are all keys the typeable pane types, so no keystroke
/// moves focus out of it. dux warns rather than refusing (the mouse and the
/// palette still work, and it does not overrule a user's bindings), so the
/// sentence has to carry the fix with it.
pub(crate) const NO_PANE_CHORD_ADVICE: &str = "no pane chord reaches dux from the typeable center pane: \
     every key bound to focus_next and focus_prev types into the agent there. Rebind focus_next \
     under [keys] in config.toml (Ctrl-o is its default) to get a keyboard way out.";

/// Where Tab and Shift-Tab go while the typeable center pane has the keyboard
/// (`[ui] tab_reaches_agent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabKey {
    /// They reach the live agent.
    ReachesAgent,
    /// They move between panes, as everywhere else.
    MovesPanes,
}

/// Keys the minimized, typeable center pane forwards to the agent's PTY
/// instead of resolving as dux bindings.
///
/// Chords belong to dux, typing belongs to the agent: Ctrl and Alt chords,
/// Tab/Shift-Tab and the page keys resolve through the binding ladder;
/// unmodified (or Shift-modified) printables, Enter, Backspace, Delete, Esc,
/// the arrows and Home/End type into the agent, or `q`, `?`, `[` and `]` would
/// make the pane untypeable.
///
/// `[ui] tab_reaches_agent` moves that line: with it on, Tab and both spellings
/// of Shift-Tab type into the agent too (and into an agent's dock terminal
/// while it is typed into), and the chords bound to
/// `focus_next`/`focus_prev` are what move panes. Pass the RAW crossterm event,
/// before backtab normalization, so both spellings are seen.
///
/// Ctrl+c is the one chord exception: it forwards to the agent (the encoder
/// emits 0x03, SIGINT), and Quit stays reachable via `q` from a non-typeable
/// pane and via the palette.
///
/// With `extended_keys` on, Super, Hyper and Meta make a chord too, so it is
/// dux's like a Ctrl or Alt chord: only a host sending extended keys reports
/// them.
///
/// The sibling of [`text_field_owns_key`]: `app::input::handle_key` suppresses
/// the Global and Center binding lookups with it while the pane is typeable
/// and at the live edge, so hints must not advertise a key it swallows.
pub(crate) fn center_typing_owns_key(
    key: &KeyEvent,
    tab_key: TabKey,
    extended_keys: ExtendedKeys,
) -> bool {
    let mods = key.modifiers;
    let chord_modifiers = if extended_keys == ExtendedKeys::On {
        KeyModifiers::CONTROL
            | KeyModifiers::ALT
            | KeyModifiers::SUPER
            | KeyModifiers::HYPER
            | KeyModifiers::META
    } else {
        KeyModifiers::CONTROL | KeyModifiers::ALT
    };
    if mods.intersects(chord_modifiers) {
        // Ctrl+c is the one chord the agent gets (see above). Any extra
        // modifier turns it back into a dux-side chord.
        return key.code == KeyCode::Char('c') && mods == KeyModifiers::CONTROL;
    }
    if tab_key == TabKey::ReachesAgent && matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        return true;
    }
    matches!(
        key.code,
        KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Esc
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
    )
}

/// A key event as the binding lookup compares it.
fn normalized_combination(key: &KeyEvent) -> KeyCombination {
    normalize_ctrl_punct(normalize_backtab(KeyCombination::from(*key).normalized()))
}

/// Whether the terminal UI reads extended keys this run: `CSI … u` keys are
/// decoded and matched by meaning, and each key reaches a child as its classic
/// bytes, with Shift-Enter as the soft newline. Decided once when the run
/// starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ExtendedKeys {
    /// Keys are read and sent exactly as a classic terminal sends them.
    #[default]
    Off,
    /// Extended keys are read, and every child gets classic keys.
    On,
}

/// Normalize `BackTab` (sent by crossterm for shift-tab) into `Tab + SHIFT`
/// so that `key!(shift-tab)` from crokey matches the actual terminal event.
fn normalize_backtab(kc: KeyCombination) -> KeyCombination {
    if matches!(kc.codes, crokey::OneToThree::One(KeyCode::BackTab)) {
        KeyCombination::new(KeyCode::Tab, kc.modifiers | KeyModifiers::SHIFT)
    } else {
        kc
    }
}

/// The tab-number actions, tab 1 first.
const SELECT_TAB_ACTIONS: [Action; 9] = [
    Action::SelectTab1,
    Action::SelectTab2,
    Action::SelectTab3,
    Action::SelectTab4,
    Action::SelectTab5,
    Action::SelectTab6,
    Action::SelectTab7,
    Action::SelectTab8,
    Action::SelectTab9,
];

/// The tab-number defaults an older dux wrote, which every config file it
/// wrote carries as live rows. None of them reached its tab on the legacy key
/// encoding (see the tab-number `BindingDef`s), so a row that still says
/// exactly that is read as the unbound default it would be today.
const DROPPED_TAB_DEFAULTS: [(Action, &str); 6] = [
    (Action::SelectTab1, "ctrl-1"),
    (Action::SelectTab2, "ctrl-2"),
    (Action::SelectTab3, "ctrl-3"),
    (Action::SelectTab5, "ctrl-5"),
    (Action::SelectTab8, "ctrl-8"),
    (Action::SelectTab9, "ctrl-9"),
];

/// The keys `[keys]` gives `action`, or `None` where it takes the default:
/// no row, or a row that is exactly one of the [`DROPPED_TAB_DEFAULTS`].
pub(crate) fn configured_keys(
    keys: &crate::config::KeysConfig,
    action: Action,
) -> Option<&Vec<String>> {
    let configured = keys.bindings.get(action.config_name())?;
    let parse = |text: &str| crokey::parse(&normalize_key_string(text)).ok();
    let is_dropped_default = DROPPED_TAB_DEFAULTS.iter().any(|(dropped, old)| {
        *dropped == action
            && matches!(configured.as_slice(), [only] if parse(only).is_some() && parse(only) == parse(old))
    });
    (!is_dropped_default).then_some(configured)
}

/// Ascending numbers written with consecutive runs of three or more collapsed
/// to a range: `[1, 2, 3, 5, 8, 9]` is `1-3, 5, 8, 9`.
fn number_runs(numbers: &[u32]) -> String {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &n in numbers {
        match runs.last_mut() {
            Some((_, end)) if end.checked_add(1) == Some(n) => *end = n,
            _ => runs.push((n, n)),
        }
    }
    runs.into_iter()
        .flat_map(|(start, end)| {
            if end - start >= 2 {
                vec![format!("{start}-{end}")]
            } else {
                (start..=end).map(|n| n.to_string()).collect()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Crossterm maps Ctrl+punctuation bytes 0x1C..0x1F to Ctrl+'4'..'7' instead
/// of the actual characters `\`, `]`, `^`, `_`. Normalize the digit back to
/// the real punctuation so that `key!(ctrl - ']')` matches what the terminal
/// actually delivers.
fn normalize_ctrl_punct(kc: KeyCombination) -> KeyCombination {
    if !kc.modifiers.contains(KeyModifiers::CONTROL) {
        return kc;
    }
    let replacement = match kc.codes {
        crokey::OneToThree::One(KeyCode::Char('4')) => '\\',
        crokey::OneToThree::One(KeyCode::Char('5')) => ']',
        crokey::OneToThree::One(KeyCode::Char('6')) => '^',
        crokey::OneToThree::One(KeyCode::Char('7')) => '_',
        _ => return kc,
    };
    KeyCombination::new(KeyCode::Char(replacement), kc.modifiers)
}

/// Returns the shared display format: lowercase modifiers, dash separator.
/// e.g. `ctrl-p`, `shift-tab`, `space`, `enter`.
/// Format for UI display: title-case modifiers, natural key names.
/// e.g. `Ctrl-p`, `Shift-Tab`, `PgDn`, `Enter`.
pub(crate) fn display_format() -> KeyCombinationFormat {
    KeyCombinationFormat::default()
}

/// Format a key combo for display in the UI.
#[cfg(test)]
pub(crate) fn format_key(kc: KeyCombination) -> String {
    display_format().to_string(kc)
}

/// Format for config file serialization: all lowercase.
/// e.g. `ctrl-p`, `shift-tab`, `pgdn`, `enter`.
fn config_format() -> KeyCombinationFormat {
    KeyCombinationFormat::default().with_lowercase_modifiers()
}

/// Format a key combo for config file serialization (all lowercase).
pub(crate) fn format_key_for_config(kc: KeyCombination) -> String {
    config_format().to_string(kc).to_lowercase()
}

/// Normalize a config key string to crokey convention before parsing.
///
/// `crokey::parse()` lowercases its input, so a bare uppercase letter like
/// `"P"` silently becomes lowercase `"p"`. This helper rewrites bare
/// uppercase letters to the explicit shift form (`"P"` → `"shift-p"`) so
/// that `crokey::parse` produces the correct `KeyCombination`.
pub(crate) fn normalize_key_string(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() == 1 && chars[0].is_ascii_uppercase() {
        format!("shift-{}", chars[0].to_ascii_lowercase())
    } else {
        s.to_string()
    }
}

// ---------------------------------------------------------------------------
// RuntimeBindings: the runtime-resolved keybinding table built from config.
// ---------------------------------------------------------------------------

/// A single runtime-resolved binding.
pub(crate) struct RuntimeBinding {
    pub action: Action,
    pub keys: Vec<KeyCombination>,
    pub scopes: &'static [BindingScope],
    pub help_section: Option<&'static str>,
    pub help_description: Option<&'static str>,
    pub hint_contexts: &'static [(HintContext, &'static str)],
    pub palette_name: Option<&'static str>,
    pub palette_description: Option<&'static str>,
}

pub(crate) struct RuntimeBindings {
    bindings: Vec<RuntimeBinding>,
    format: KeyCombinationFormat,
    /// Whether the terminal UI reads extended keys this run; see
    /// [`Self::set_extended_keys`].
    extended_keys: ExtendedKeys,
}

impl RuntimeBindings {
    /// Build runtime bindings from a [`KeysConfig`].
    /// Parses key strings from the config, falling back to defaults for
    /// missing or unparseable entries.
    pub(crate) fn from_keys_config(keys: &crate::config::KeysConfig) -> Self {
        let resolved = resolve_keys(keys);
        Self::new(|action| {
            resolved
                .iter()
                .find(|(resolved_action, ..)| *resolved_action == action)
                .map_or_default(|(_, keys, _)| keys.clone())
        })
    }

    /// Build runtime bindings from parsed config keys.
    /// `keys_for` returns the parsed `KeyCombination`s for a given action.
    pub(crate) fn new(keys_for: impl Fn(Action) -> Vec<KeyCombination>) -> Self {
        let format = display_format();
        let bindings = BINDING_DEFS
            .iter()
            .map(|def| {
                let keys = keys_for(def.action);
                // The palette name/description come from the core registry
                // (`dux_core::palette`), the single source of truth for the TUI
                // palette. Every row there is listed by the TUI; an action with
                // no row (e.g. `EditConfig`, which only ever had a web-palette
                // row) simply carries no palette name and is never listed. The
                // exhaustiveness test pins that join in both directions.
                let core_palette = dux_core::palette::find_by_action(def.action);
                RuntimeBinding {
                    action: def.action,
                    keys,
                    scopes: def.scopes,
                    help_section: def.help.as_ref().map(|h| h.section),
                    help_description: def.help.as_ref().map(|h| h.description),
                    hint_contexts: def.hint_contexts,
                    palette_name: core_palette.map(|c| c.name),
                    palette_description: core_palette.map(|c| c.description),
                }
            })
            .collect();
        Self {
            bindings,
            format,
            extended_keys: ExtendedKeys::Off,
        }
    }

    /// Whether the terminal UI reads extended keys this run. With it on, a
    /// plain binding on Enter, Esc or Backspace also takes the key with Shift
    /// (see [`Self::lookup`]), because a classic terminal sends identical bytes
    /// for those keys with and without Shift.
    pub(crate) fn set_extended_keys(&mut self, extended_keys: ExtendedKeys) {
        self.extended_keys = extended_keys;
    }

    /// Whether `key` is one of the keys bound to `action`, in any scope, with
    /// exactly the modifiers it names: the decoded-key twin of
    /// [`Self::byte_patterns_for`].
    pub(crate) fn binds_exactly(&self, action: Action, key: &KeyEvent) -> bool {
        let incoming = normalized_combination(key);
        self.bindings
            .iter()
            .filter(|binding| binding.action == action)
            .flat_map(|binding| binding.keys.iter())
            .any(|bound| {
                let bound = normalize_ctrl_punct(normalize_backtab(bound.normalized()));
                bound.codes == incoming.codes && bound.modifiers == incoming.modifiers
            })
    }

    /// Every action's binding, in declaration order.
    pub(crate) fn bindings(&self) -> &[RuntimeBinding] {
        &self.bindings
    }

    /// Find the action for a key event in the given scope.
    /// Plain bindings (no modifiers) reject Ctrl/Alt combos so that e.g.
    /// Ctrl+d does not accidentally match a plain `d` binding. A modifier
    /// binding also takes a chord holding MORE modifiers than it names, but a
    /// binding naming exactly the modifiers held wins over it, so binding
    /// `ctrl-alt-x` beside `ctrl-x` makes both reachable. Across scopes the
    /// key handler applies the same rule through [`Self::lookup_exact`].
    pub(crate) fn lookup(&self, key: &KeyEvent, scope: BindingScope) -> Option<Action> {
        self.lookup_matching(key, scope, ModifierMatch::Exact)
            .or_else(|| self.lookup_matching(key, scope, ModifierMatch::Extending))
    }

    /// The action in `scope` bound to exactly the key and modifiers of `key`,
    /// never one a chord holding more modifiers merely extends.
    pub(crate) fn lookup_exact(&self, key: &KeyEvent, scope: BindingScope) -> Option<Action> {
        self.lookup_matching(key, scope, ModifierMatch::Exact)
    }

    fn lookup_matching(
        &self,
        key: &KeyEvent,
        scope: BindingScope,
        modifiers: ModifierMatch,
    ) -> Option<Action> {
        let incoming = normalized_combination(key);
        self.bindings
            .iter()
            .filter(|b| b.scopes.contains(&scope))
            .find(|b| {
                b.keys.iter().any(|k| {
                    let norm = normalize_ctrl_punct(normalize_backtab(k.normalized()));
                    if norm.codes != incoming.codes {
                        return false;
                    }
                    if modifiers == ModifierMatch::Exact {
                        incoming.modifiers == norm.modifiers
                    } else if norm.modifiers.is_empty() {
                        // Plain binding: reject if any modifier is pressed,
                        // except Shift on a key a classic terminal sends the
                        // same with and without it.
                        incoming.modifiers.is_empty()
                            || (self.extended_keys == ExtendedKeys::On
                                && incoming.modifiers == KeyModifiers::SHIFT
                                && matches!(
                                    norm.codes,
                                    crokey::OneToThree::One(
                                        KeyCode::Enter | KeyCode::Esc | KeyCode::Backspace
                                    )
                                ))
                    } else {
                        incoming.modifiers.contains(norm.modifiers)
                    }
                })
            })
            .map(|b| b.action)
    }

    /// Display label for the first key combo of an action.
    /// Uses natural casing (e.g. "`PgDn`", "shift-Tab") suitable for UI display.
    pub(crate) fn label_for(&self, action: Action) -> String {
        self.bindings
            .iter()
            .find(|b| b.action == action)
            .and_then(|b| b.keys.first())
            .map_or_default(|k| self.format.to_string(*k))
    }

    /// Display labels for all key combos of an action, one per key, for a
    /// hint that names each key as its own badge.
    pub(crate) fn labels_list_for(&self, action: Action) -> Vec<String> {
        self.bindings
            .iter()
            .find(|b| b.action == action)
            .map_or_default(|b| b.keys.iter().map(|k| self.format.to_string(*k)).collect())
    }

    /// Display labels for all key combos of an action, joined with `/`.
    /// Uses natural casing (e.g. "ctrl-f/PgDn") suitable for UI display.
    pub(crate) fn labels_for(&self, action: Action) -> String {
        self.bindings
            .iter()
            .find(|b| b.action == action)
            .map_or_default(|b| {
                b.keys
                    .iter()
                    .map(|k| self.format.to_string(*k))
                    .collect::<Vec<_>>()
                    .join("/")
            })
    }

    /// Display labels for every key of an action that satisfies `reachable`.
    pub(crate) fn labels_reaching(
        &self,
        action: Action,
        reachable: impl Fn(KeyCombination) -> bool,
    ) -> Vec<String> {
        self.bindings
            .iter()
            .find(|b| b.action == action)
            .map_or_default(|b| {
                b.keys
                    .iter()
                    .copied()
                    .filter(|k| reachable(*k))
                    .map(|k| self.format.to_string(k))
                    .collect()
            })
    }

    /// The server status screen's entries for the `?` help: its scroll keys,
    /// read from the bindings and only those that reach the screen, then its own
    /// return and quit keys, which are not bindings.
    pub(crate) fn server_screen_help(&self) -> Vec<(String, &'static str)> {
        let label = |action| {
            self.labels_reaching(action, server_screen_reaches)
                .join("/")
        };
        let first = |action| {
            self.labels_reaching(action, server_screen_reaches)
                .into_iter()
                .next()
                .unwrap_or_default()
        };
        let pair = |up: Action, down: Action| match (first(up), first(down)) {
            (up, down) if !up.is_empty() && !down.is_empty() => format!("{up}/{down}"),
            (up, down) => format!("{up}{down}"),
        };
        let mut entries = vec![
            (
                pair(Action::ScrollLineUp, Action::ScrollLineDown),
                "Scroll the server log a line up or down",
            ),
            (
                pair(Action::ScrollPageUp, Action::ScrollPageDown),
                "Scroll the server log a page up or down",
            ),
            (
                label(Action::ScrollToTop),
                "Jump to the oldest line of the server log",
            ),
            (
                label(Action::ScrollToBottom),
                "Jump to the latest line of the server log and follow it again",
            ),
        ];
        entries.retain(|(label, _)| !label.is_empty());
        entries.push(("q/Esc".to_string(), "Stop the web server and return to dux"));
        entries.push(("Ctrl-c".to_string(), "Stop the web server and quit dux"));
        entries
    }

    /// First key combination of an action that satisfies `reachable`.
    ///
    /// A surface that routes some keys elsewhere before consulting the
    /// bindings (see [`text_field_owns_key`]) must not advertise a key it
    /// swallows. Passing the surface's own suppression rule here keeps the
    /// hint and the routing reading from one predicate.
    pub(crate) fn first_key_reaching(
        &self,
        action: Action,
        reachable: impl Fn(KeyCombination) -> bool,
    ) -> Option<KeyCombination> {
        self.bindings
            .iter()
            .find(|b| b.action == action)
            .and_then(|b| b.keys.iter().copied().find(|k| reachable(*k)))
    }

    /// Display label for the first key combination of an action that satisfies
    /// `reachable`, or `None` when the surface suppresses every one of them.
    pub(crate) fn label_for_reaching(
        &self,
        action: Action,
        reachable: impl Fn(KeyCombination) -> bool,
    ) -> Option<String> {
        self.first_key_reaching(action, reachable)
            .map(|k| self.format.to_string(k))
    }

    /// Display label for an action inside a dialog whose single-line text field
    /// owns the letters and the horizontal arrows ([`text_field_owns_key`]).
    ///
    /// `None` means the user has rebound the action so that every one of its
    /// keys is swallowed by the field there; a caller must then drop the hint
    /// rather than name a key that types a character.
    pub(crate) fn label_for_text_field_dialog(&self, action: Action) -> Option<String> {
        self.label_for_reaching(action, |k| !text_field_owns_key(k, self.extended_keys))
    }

    /// Display label for an action's first key that still reaches the bindings
    /// from the typeable center pane ([`center_typing_owns_key`]).
    ///
    /// `None` means every one of the action's keys types into the agent there,
    /// so the hint must drop rather than name a key the pane swallows. This is
    /// what keeps the hint from naming Tab once `tab_reaches_agent` hands it
    /// over.
    pub(crate) fn label_for_typeable_center(
        &self,
        action: Action,
        tab_key: TabKey,
    ) -> Option<String> {
        self.label_for_reaching(action, |k| {
            let event: KeyEvent = k.into();
            !center_typing_owns_key(&event, tab_key, self.extended_keys)
        })
    }

    /// Whether `tab_reaches_agent` leaves the typeable center pane with no
    /// keyboard way out: every key bound to `focus_next` AND every key bound to
    /// `focus_prev` types into the agent there, so nothing on the keyboard
    /// moves focus off the pane. A user who rebinds both to Tab alone lands
    /// here, and the surfaces answer with [`NO_PANE_CHORD_ADVICE`].
    pub(crate) fn typeable_center_traps_focus(&self, tab_key: TabKey) -> bool {
        tab_key == TabKey::ReachesAgent
            && self
                .label_for_typeable_center(Action::FocusNext, TabKey::ReachesAgent)
                .is_none()
            && self
                .label_for_typeable_center(Action::FocusPrev, TabKey::ReachesAgent)
                .is_none()
    }

    /// Combined label for two related actions (e.g. `MoveDown` + `MoveUp` → "j/k").
    /// Takes the first key from each action.
    pub(crate) fn combined_label(&self, a: Action, b: Action) -> String {
        let la = self.label_for(a);
        let lb = self.label_for(b);
        if la.is_empty() && lb.is_empty() {
            String::new()
        } else if la.is_empty() {
            lb
        } else if lb.is_empty() {
            la
        } else {
            format!("{la}/{lb}")
        }
    }

    /// Status-bar hints for a given context, in display order, for the
    /// actions `keep` accepts.
    pub(crate) fn hints_for(
        &self,
        ctx: HintContext,
        keep: impl Fn(Action) -> bool,
    ) -> Vec<(String, &'static str)> {
        let mut result = Vec::new();
        for b in self.bindings.iter().filter(|b| keep(b.action)) {
            for &(hint_ctx, desc) in b.hint_contexts {
                if hint_ctx == ctx {
                    // For MoveDown/MoveUp, show combined "j/k" style label
                    let label = if b.action == Action::MoveDown {
                        self.combined_label(Action::MoveDown, Action::MoveUp)
                    } else {
                        self.label_for(b.action)
                    };
                    result.push((label, desc));
                }
            }
        }
        result
    }

    /// Help overlay sections grouped by section name, in display order.
    pub(crate) fn help_sections(&self) -> Vec<(&'static str, Vec<(String, String)>)> {
        let mut sections: Vec<(&str, Vec<(String, String)>)> = HELP_SECTION_ORDER
            .iter()
            .map(|&s| (s, Vec::new()))
            .collect();
        for b in &self.bindings {
            if let (Some(section), Some(description)) = (b.help_section, b.help_description) {
                let (label, description) = match b.action {
                    // For MoveDown, show combined "j/k" label
                    Action::MoveDown => (
                        self.combined_label(Action::MoveDown, Action::MoveUp),
                        description.to_string(),
                    ),
                    Action::SelectTab1 => self.tab_number_help(description),
                    _ => (self.labels_for(b.action), description.to_string()),
                };
                if label.is_empty() {
                    continue;
                }
                for sec in &mut sections {
                    if sec.0 == section {
                        sec.1.push((label, description));
                        break;
                    }
                }
            }
        }
        sections.push((
            SERVER_SCREEN_HELP_SECTION,
            self.server_screen_help()
                .into_iter()
                .map(|(label, description)| (label, description.to_string()))
                .collect(),
        ));
        sections.retain(|(_, entries)| !entries.is_empty());
        sections
    }

    /// The one help row for the nine tab-number actions: every key bound to any
    /// of them, and which tab numbers have none and how to give them one.
    fn tab_number_help(&self, description: &str) -> (String, String) {
        let mut labels = Vec::new();
        let mut unbound = Vec::new();
        for (number, action) in (1..).zip(SELECT_TAB_ACTIONS) {
            let label = self.labels_for(action);
            if label.is_empty() {
                unbound.push(number);
            } else {
                labels.push(label);
            }
        }
        let description = if unbound.is_empty() {
            description.to_string()
        } else {
            format!(
                "{description} (no key for {}: bind select_tab_N in config)",
                number_runs(&unbound)
            )
        };
        // A row needs a key badge, and with no tab key bound the hint about
        // binding one is the whole point of the row.
        let label = if labels.is_empty() {
            "unbound".to_string()
        } else {
            labels.join("/")
        };
        (label, description)
    }

    /// All palette-visible bindings matching a filter string, in two tiers.
    ///
    /// `direct` is a phrase match: case-insensitive, runs of whitespace and
    /// dashes interchangeable, and the whole query has to appear contiguously
    /// in the command name or, failing that, its description, so `open current
    /// pr` finds `open-current-pr` and `new tab` finds nothing.
    ///
    /// `other` is the looser tier, listed after the phrase hits: the words in
    /// any order, each possibly partial, ranked by
    /// [`dux_core::palette::search`], with everything already in `direct`
    /// removed. The two tiers tokenize differently, so a single word can reach
    /// it too: the scorer strips apostrophes, so `agents` reaches a description
    /// saying `agent's` while the phrase tier, matching the text as written,
    /// does not.
    pub(crate) fn palette_matches(&self, input: &str) -> PaletteMatches<'_> {
        let direct = self.direct_palette_matches(input);
        let other = dux_core::palette::search::ranked_matches(input)
            .into_iter()
            .map(|hit| dux_core::palette::PALETTE_COMMANDS[hit.index].name)
            .filter(|name| {
                !direct
                    .iter()
                    .any(|binding| binding.palette_name == Some(*name))
            })
            .filter_map(|name| {
                self.bindings
                    .iter()
                    .find(|binding| binding.palette_name == Some(name))
            })
            .collect();
        PaletteMatches { direct, other }
    }

    /// Both tiers of [`RuntimeBindings::palette_matches`] as one flat list,
    /// the direct hits first. That flat list is what the palette draws and
    /// what its cursor indexes; the tiers exist to fix the order, not to be
    /// shown apart.
    pub(crate) fn filtered_palette(&self, input: &str) -> Vec<&RuntimeBinding> {
        let matches = self.palette_matches(input);
        let mut flat = matches.direct;
        flat.extend(matches.other);
        flat
    }

    /// The contiguous-phrase tier, which is the palette's original matching.
    fn direct_palette_matches(&self, input: &str) -> Vec<&RuntimeBinding> {
        let needle = normalize_palette_match(input);
        if needle.is_empty() {
            return self
                .bindings
                .iter()
                .filter(|b| b.palette_name.is_some())
                .collect();
        }
        let mut name_matches = Vec::new();
        let mut desc_matches = Vec::new();
        for b in &self.bindings {
            if let Some(name) = b.palette_name {
                if normalize_palette_match(name).contains(&needle) {
                    name_matches.push(b);
                } else if let Some(desc) = b.palette_description
                    && normalize_palette_match(desc).contains(&needle)
                {
                    desc_matches.push(b);
                }
            }
        }
        name_matches.extend(desc_matches);
        name_matches
    }
}

/// The palette's matches in two tiers rather than one merged ranking,
/// because the looser hits are meant to sit BELOW the exact ones rather than
/// be interleaved with them by a score. Nothing draws a boundary between
/// them; the split is only how the flat list gets its order.
pub(crate) struct PaletteMatches<'a> {
    /// Contiguous-phrase matches, in the palette's canonical table order.
    pub direct: Vec<&'a RuntimeBinding>,
    /// Looser matches (words in any order, partial words), best first, with
    /// the direct hits removed.
    pub other: Vec<&'a RuntimeBinding>,
}

/// Lowercase `s` and collapse any run of whitespace or dash characters into a
/// single `-`, with no leading or trailing separator. This lets the palette
/// match natural-language queries like `open current pr` against dashed
/// command names like `open-current-pr`.
fn normalize_palette_match(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_was_sep = false;
    for c in s.chars() {
        if c.is_whitespace() || c == '-' {
            if !out.is_empty() {
                last_was_sep = true;
            }
        } else {
            if last_was_sep {
                out.push('-');
                last_was_sep = false;
            }
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Conflict detection: reject configs with duplicate keys in the same scope.
// ---------------------------------------------------------------------------

/// How two bindings of one key meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConflictKind {
    /// One lookup holds both, so which runs depends on declaration order.
    Collision,
    /// A global binding is answered before the pane's own: `action_a` is the
    /// global action and `action_b` the pane action that never runs on that
    /// key.
    Shadowed,
}

/// A detected conflict: the same key is bound to two actions in a shared scope.
#[derive(Debug, Clone)]
pub(crate) struct KeyConflict {
    /// The key both bind, as config text. Kept for the tests that check
    /// which key conflicted: no message prints it, since a binding is never
    /// repeated in an error (see `config::key_binding_problems`).
    #[cfg(test)]
    pub key_label: String,
    pub scope: BindingScope,
    pub kind: ConflictKind,
    pub action_a: &'static str,
    pub action_b: &'static str,
}

/// How a binding's modifiers must match the modifiers a chord holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModifierMatch {
    /// The chord holds exactly the binding's modifiers.
    Exact,
    /// The chord holds at least the binding's modifiers.
    Extending,
}

/// Check whether two `KeyCombination` values would conflict in `lookup()`.
///
/// Mirrors the matching semantics of `RuntimeBindings::lookup()`: two bindings
/// conflict only when they name the same key with the same modifiers. A plain
/// binding never takes a modified chord, and a modifier binding takes a chord
/// holding more modifiers only when no binding names that chord exactly, in
/// its own scope or, for a global binding, in the focused pane (the key
/// handler defers a global that only extends the chord to a pane binding that
/// names it), so a binding is never shadowed by one it extends.
fn keys_conflict(a: &KeyCombination, b: &KeyCombination) -> bool {
    let na = normalize_ctrl_punct(normalize_backtab(a.normalized()));
    let nb = normalize_ctrl_punct(normalize_backtab(b.normalized()));
    na.codes == nb.codes && na.modifiers == nb.modifiers
}

/// Defaults added after configs already existed. A `[keys]` written
/// before one of these could not have avoided it, so where its default key
/// meets a key the file binds to another action on purpose, the default steps
/// aside and the action starts unbound, with a warning saying how to bind it
/// ([`late_default_warnings`]), rather than refusing a config that loaded the
/// day before. For every other default a collision refuses.
///
/// The Pull requests modal's own keys are late too, and so is what a binding
/// of the shared `move_up`/`move_down` there now meets: those two answer in
/// the modal as well, so a file giving one of them a modal key (`shift-j`)
/// keeps it and the modal's default steps aside.
const LATE_DEFAULTS: &[Action] = &[
    Action::NextPullRequest,
    Action::CycleTerminalLayout,
    Action::PullRequestsAttach,
    Action::PullRequestHideOrDetach,
    Action::PullRequestsToggleHidden,
    Action::PullRequestsToggleView,
    Action::PullRequestsToggleSort,
    Action::PullRequestMoveUp,
    Action::PullRequestMoveDown,
    Action::PullRequestMoveTop,
];

fn parse_configured(key_strs: &[String]) -> Vec<KeyCombination> {
    key_strs
        .iter()
        .filter_map(|s| crokey::parse(&normalize_key_string(s)).ok())
        .collect()
}

/// The action whose explicit `[keys]` binding a late default steps aside
/// for, when one does: the file leaves `def` out and binds one of its default
/// keys to another action that a keystroke could reach beside it.
fn late_default_holder(keys: &crate::config::KeysConfig, def: &BindingDef) -> Option<Action> {
    if !LATE_DEFAULTS.contains(&def.action) || configured_keys(keys, def.action).is_some() {
        return None;
    }
    BINDING_DEFS.iter().find_map(|other| {
        if other.action == def.action {
            return None;
        }
        let bound = parse_configured(configured_keys(keys, other.action)?);
        let collides = def
            .default_keys
            .iter()
            .any(|ours| bound.iter().any(|theirs| keys_conflict(ours, theirs)));
        let meets = def.scopes.iter().any(|ours| {
            other.scopes.iter().any(|theirs| {
                conflict_scope((def.action, *ours), (other.action, *theirs)).is_some()
            })
        });
        (collides && meets).then_some(other.action)
    })
}

/// One warning per late default that stepped aside, naming the action, the
/// binding it gave way to, and how to bind it.
pub(crate) fn late_default_warnings(keys: &crate::config::KeysConfig) -> Vec<String> {
    BINDING_DEFS
        .iter()
        .filter_map(|def| {
            let holder = late_default_holder(keys, def)?;
            let key = def
                .default_keys
                .first()
                .map_or_default(|key| display_format().to_string(*key));
            Some(format!(
                "[keys] {action} starts unbound: its default key, {key}, is already bound to \
                 {holder} in your config. Add a {action} row under [keys] with a key of your own \
                 to use it.",
                action = def.action.config_name(),
                holder = holder.config_name(),
            ))
        })
        .collect()
}

/// Build the resolved key list for each action (config overrides, falling
/// back to defaults), applying `normalize_key_string` to config values. A
/// late default that meets an explicit binding resolves to no key at all.
fn resolve_keys(
    keys: &crate::config::KeysConfig,
) -> Vec<(Action, Vec<KeyCombination>, &'static [BindingScope])> {
    BINDING_DEFS
        .iter()
        .map(|def| {
            let resolved = match configured_keys(keys, def.action) {
                Some(key_strs) => parse_configured(key_strs),
                None if late_default_holder(keys, def).is_some() => Vec::new(),
                None => def.default_keys.to_vec(),
            };
            (def.action, resolved, def.scopes)
        })
        .collect()
}

/// The scope a collision between these two scopes is reported under, or `None`
/// when the same keystroke can never reach both.
///
/// A surface whose key handler consults one scope and then falls through to
/// another makes those two collide even though no binding lists both, and the
/// fallback is silently shadowed by the first lookup. Such a pair reports under
/// the scope the user can see, not whichever was declared first.
///
/// The project chooser is such a ladder: its handler asks `ProjectChooser` and
/// then `Palette` (`app::input`), and so is the Pull requests modal, which asks
/// `PullRequestList` and then `Palette`. So is a dialog whose body scrolls (a Confirm
/// dialog too tall for the screen, an error dialog's message): its own
/// `Dialog` keys win and the `Help` scope's scroll keys are the fallback, so a
/// key bound in both reports under `Dialog`. So is the main key handler, which
/// asks `Global` before the focused pane or resize mode (see
/// [`global_shadows`]), so a global action on a pane's key reports under the
/// pane. Add a rule here whenever a handler grows another fallback, or the
/// shadowing goes unreported.
///
/// The answer also says how the two meet: a collision inside one lookup, or a
/// global binding shadowing a pane's, and for a shadow whether `b` is the
/// global side (`true`), so the report can name the global action first.
fn conflict_scope(
    (action_a, a): (Action, BindingScope),
    (action_b, b): (Action, BindingScope),
) -> Option<(BindingScope, ConflictKind, bool)> {
    if a == b {
        return Some((a, ConflictKind::Collision, false));
    }
    match (a, b) {
        (BindingScope::Global, pane) if global_shadows(action_a, pane) => {
            Some((pane, ConflictKind::Shadowed, false))
        }
        (pane, BindingScope::Global) if global_shadows(action_b, pane) => {
            Some((pane, ConflictKind::Shadowed, true))
        }
        (BindingScope::ProjectChooser, BindingScope::Palette)
        | (BindingScope::Palette, BindingScope::ProjectChooser) => {
            Some((BindingScope::ProjectChooser, ConflictKind::Collision, false))
        }
        (BindingScope::Dialog, BindingScope::Help) | (BindingScope::Help, BindingScope::Dialog) => {
            Some((BindingScope::Dialog, ConflictKind::Collision, false))
        }
        (BindingScope::PullRequestList, BindingScope::Palette)
        | (BindingScope::Palette, BindingScope::PullRequestList) => Some((
            BindingScope::PullRequestList,
            ConflictKind::Collision,
            false,
        )),
        _ => None,
    }
}

/// Whether a `Global` binding of `action` is answered before `scope`'s own
/// bindings on the same key. The main key handler (`app::input`) asks `Global`
/// before the focused pane and before resize mode, except that `Quit` gives way
/// to the agent and files panes when they bind its key. Every other scope is
/// answered by a handler that runs before `Global` is consulted.
fn global_shadows(action: Action, scope: BindingScope) -> bool {
    match scope {
        BindingScope::Left | BindingScope::Resize => true,
        BindingScope::Center | BindingScope::Files => action != Action::Quit,
        BindingScope::Global
        | BindingScope::Interactive
        | BindingScope::Palette
        | BindingScope::Browser
        | BindingScope::RuntimeKill
        | BindingScope::StartupCommandLogs
        | BindingScope::MacroList
        | BindingScope::PullRequestList
        | BindingScope::ProjectChooser
        | BindingScope::Dialog
        | BindingScope::CommitInput
        | BindingScope::Help
        | BindingScope::ServerScreen => false,
    }
}

/// Every action bound in interactive mode to a key that sends no bytes of its
/// own. Interactive mode matches the raw bytes the terminal sends, and on a
/// classic host a chord such as Ctrl-5 arrives as another key's byte or as
/// nothing at all: the binding can never fire there. No byte is guessed for
/// it, because the guess would fire on that other key too. When the host sends
/// extended keys, the chord arrives as a `CSI … u` key and is matched by
/// meaning, so it fires in fullscreen after all.
pub(crate) fn unmatchable_interactive_bindings(
    keys: &crate::config::KeysConfig,
) -> Vec<&'static str> {
    resolve_keys(keys)
        .into_iter()
        .filter(|(_, bound, scopes)| {
            scopes.contains(&BindingScope::Interactive)
                && bound
                    .iter()
                    .any(|kc| key_combination_to_bytes(kc).is_none())
        })
        .map(|(action, _, _)| action.config_name())
        .collect()
}

/// Detect key combination conflicts across bindings that share scopes.
///
/// Returns all pairs of actions that bind the same normalized key in at least
/// one overlapping scope (see [`conflict_scope`], which also decides which
/// scope such a pair is reported under). This is called during config
/// validation to prevent silent shadowing (where declaration order would pick a
/// winner).
pub(crate) fn detect_conflicts(keys: &crate::config::KeysConfig) -> Vec<KeyConflict> {
    let resolved = resolve_keys(keys);
    #[cfg(test)]
    let format = config_format();
    let mut conflicts = Vec::new();

    for i in 0..resolved.len() {
        for j in (i + 1)..resolved.len() {
            let (action_a, keys_a, scopes_a) = &resolved[i];
            let (action_b, keys_b, scopes_b) = &resolved[j];

            // Find the scopes a keystroke could reach both bindings through,
            // each named the way it will be reported.
            let mut shared_scopes: Vec<(BindingScope, ConflictKind, bool)> = Vec::new();
            for sa in *scopes_a {
                for sb in *scopes_b {
                    if let Some(meeting) = conflict_scope((*action_a, *sa), (*action_b, *sb))
                        && !shared_scopes.iter().any(|(scope, ..)| *scope == meeting.0)
                    {
                        shared_scopes.push(meeting);
                    }
                }
            }
            if shared_scopes.is_empty() {
                continue;
            }

            // Check every key pair for conflicts.
            for ka in keys_a {
                for kb in keys_b {
                    if keys_conflict(ka, kb) {
                        #[cfg(test)]
                        let label = format.to_string(ka.normalized()).to_lowercase();
                        for &(scope, kind, b_first) in &shared_scopes {
                            let (first, second) = if b_first {
                                (action_b, action_a)
                            } else {
                                (action_a, action_b)
                            };
                            conflicts.push(KeyConflict {
                                #[cfg(test)]
                                key_label: label.clone(),
                                scope,
                                kind,
                                action_a: first.config_name(),
                                action_b: second.config_name(),
                            });
                        }
                    }
                }
            }
        }
    }

    conflicts
}

// ---------------------------------------------------------------------------
// Byte-level binding matching for raw stdin passthrough in interactive mode.
// ---------------------------------------------------------------------------

/// A single intercepted binding: the raw byte pattern and the action it maps
/// to. `conditional` is true for bindings that only fire when scrollback is
/// active (ScrollLineUp/Down).
#[derive(Debug, Clone)]
pub(crate) struct InteractiveByteBinding {
    pub pattern: Vec<u8>,
    pub action: Action,
    pub conditional: bool,
}

/// Precomputed byte patterns for all `Interactive`-scoped bindings.
/// Built once at startup and stored on `App`.
#[derive(Debug, Clone)]
pub(crate) struct InteractiveBytePatterns {
    pub bindings: Vec<InteractiveByteBinding>,
}

impl InteractiveBytePatterns {
    /// Match a raw byte sequence against the intercepted bindings.
    /// Returns the action and whether it's conditional on scrollback.
    pub(crate) fn match_sequence(&self, seq: &[u8]) -> Option<(Action, bool)> {
        self.bindings
            .iter()
            .find(|b| b.pattern == seq)
            .map(|b| (b.action, b.conditional))
    }
}

impl RuntimeBindings {
    /// The raw byte patterns of every key bound to `action`, whatever its
    /// scope. Keys with no byte form are skipped.
    pub(crate) fn byte_patterns_for(&self, action: Action) -> Vec<Vec<u8>> {
        self.bindings
            .iter()
            .filter(|rb| rb.action == action)
            .flat_map(|rb| rb.keys.iter().filter_map(key_combination_to_bytes))
            .collect()
    }

    /// Build byte patterns for all `Interactive`-scoped bindings.
    /// Each key combination is converted to its raw terminal byte
    /// representation. Bindings that cannot be byte-encoded are skipped.
    pub(crate) fn interactive_byte_patterns(&self) -> InteractiveBytePatterns {
        let mut bindings = Vec::new();
        for rb in &self.bindings {
            if !rb.scopes.contains(&BindingScope::Interactive) {
                continue;
            }
            for kc in &rb.keys {
                if let Some(bytes) = key_combination_to_bytes(kc) {
                    bindings.push(InteractiveByteBinding {
                        pattern: bytes,
                        action: rb.action,
                        conditional: scrolls_only_when_scrolled_back(rb.action),
                    });
                }
            }
        }
        InteractiveBytePatterns { bindings }
    }
}

/// Whether an interactive-mode `action` acts only while the pane is scrolled
/// back, its key otherwise reaching the child. Page-scroll keys always act, and
/// non-interactive views scroll unconditionally.
pub(crate) fn scrolls_only_when_scrolled_back(action: Action) -> bool {
    matches!(
        action,
        Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollToBottom
            | Action::ScrollToTop
    )
}

/// Convert a `KeyCombination` to the raw byte sequence a terminal would send.
/// Returns `None` for key types that can't be represented as bytes (e.g. mouse
/// buttons or function keys beyond F12).
///
/// This is a thin adapter over `key_encode::encode_key`, which owns the one
/// key-to-bytes table; do not grow a second copy of that table here.
pub(crate) fn key_combination_to_bytes(kc: &KeyCombination) -> Option<Vec<u8>> {
    use crokey::OneToThree::One;

    let norm = kc.normalized();
    match norm.codes {
        // app_cursor is false on purpose: these patterns match bytes the HOST
        // sends to dux, and dux never sets DECCKM on the host, so cursor keys
        // always arrive in the CSI form.
        One(code) => crate::key_encode::encode_key(
            code,
            norm.modifiers,
            crate::key_encode::CursorKeys::Normal,
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_bindings() -> RuntimeBindings {
        RuntimeBindings::new(|action| {
            BINDING_DEFS
                .iter()
                .find(|d| d.action == action)
                .map_or_default(|d| d.default_keys.to_vec())
        })
    }

    #[test]
    fn an_exact_chord_wins_over_a_binding_it_extends() {
        let bindings = RuntimeBindings::new(|action| match action {
            Action::Confirm => vec![crokey::parse("ctrl-x").unwrap()],
            Action::ToggleSelection => vec![crokey::parse("ctrl-alt-x").unwrap()],
            _ => Vec::new(),
        });
        let chord = |modifiers| KeyEvent::new(KeyCode::Char('x'), modifiers);
        assert_eq!(
            bindings.lookup(
                &chord(KeyModifiers::CONTROL | KeyModifiers::ALT),
                BindingScope::Dialog
            ),
            Some(Action::ToggleSelection),
            "the binding naming every modifier held is the one that fires"
        );
        assert_eq!(
            bindings.lookup(&chord(KeyModifiers::CONTROL), BindingScope::Dialog),
            Some(Action::Confirm)
        );
        assert_eq!(
            bindings.lookup(
                &chord(KeyModifiers::CONTROL | KeyModifiers::SUPER),
                BindingScope::Dialog
            ),
            Some(Action::Confirm),
            "a chord nothing names exactly still reaches the binding it extends"
        );

        // With extended keys, a plain Enter, Esc or Backspace binding also takes
        // the key with Shift, which a classic terminal never told apart; an
        // explicit Shift binding still wins, and no other key or modifier is
        // let through.
        let mut plain = RuntimeBindings::new(|action| match action {
            Action::Confirm => vec![crokey::parse("enter").unwrap()],
            Action::CloseOverlay => vec![crokey::parse("esc").unwrap()],
            Action::ToggleSelection => vec![crokey::parse("backspace").unwrap()],
            Action::OpenPalette => vec![crokey::parse("x").unwrap()],
            _ => Vec::new(),
        });
        let key = |code, modifiers| KeyEvent::new(code, modifiers);
        let shifted = |code| key(code, KeyModifiers::SHIFT);
        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Backspace] {
            assert_eq!(
                plain.lookup(&shifted(code), BindingScope::Dialog),
                None,
                "{code:?}: a classic run keeps today's matching"
            );
        }
        plain.set_extended_keys(ExtendedKeys::On);
        assert_eq!(
            plain.lookup(&shifted(KeyCode::Enter), BindingScope::Dialog),
            Some(Action::Confirm)
        );
        assert_eq!(
            plain.lookup(&shifted(KeyCode::Esc), BindingScope::Dialog),
            Some(Action::CloseOverlay)
        );
        assert_eq!(
            plain.lookup(&shifted(KeyCode::Backspace), BindingScope::Dialog),
            Some(Action::ToggleSelection)
        );
        assert_eq!(
            plain.lookup_exact(&shifted(KeyCode::Enter), BindingScope::Dialog),
            None,
            "the exact lookup fullscreen uses has no Shift allowance"
        );
        assert_eq!(
            plain.lookup(
                &key(KeyCode::Enter, KeyModifiers::CONTROL),
                BindingScope::Dialog
            ),
            None,
            "only Shift is let through"
        );
        assert_eq!(
            plain.lookup(
                &key(KeyCode::Char('X'), KeyModifiers::SHIFT),
                BindingScope::Dialog
            ),
            None,
            "only Enter, Esc and Backspace take Shift"
        );
        let mut explicit = RuntimeBindings::new(|action| match action {
            Action::Confirm => vec![crokey::parse("enter").unwrap()],
            Action::ToggleSelection => vec![crokey::parse("shift-enter").unwrap()],
            _ => Vec::new(),
        });
        explicit.set_extended_keys(ExtendedKeys::On);
        assert_eq!(
            explicit.lookup(&shifted(KeyCode::Enter), BindingScope::Dialog),
            Some(Action::ToggleSelection),
            "an explicit shift-enter binding wins"
        );
    }

    #[test]
    fn text_field_owns_letters_and_horizontal_arrows_only() {
        // Owned by the field: it types these or moves its caret with them.
        for key in [
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Left, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
        ] {
            assert!(
                text_field_owns_key(key, ExtendedKeys::Off),
                "{key:?} belongs to the field"
            );
        }
        // Not owned: these still reach the dialog's bindings.
        for key in [
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
        ] {
            assert!(
                !text_field_owns_key(key, ExtendedKeys::Off),
                "{key:?} reaches the bindings"
            );
        }
    }

    #[test]
    fn a_super_hyper_or_meta_chord_is_not_typing_in_a_text_field_with_extended_keys() {
        for modifier in [KeyModifiers::SUPER, KeyModifiers::HYPER, KeyModifiers::META] {
            let chord = KeyEvent::new(KeyCode::Char('x'), modifier);
            assert!(
                !text_field_owns_key(chord, ExtendedKeys::On),
                "{modifier:?}-x reaches the bindings"
            );
            assert!(
                text_field_owns_key(chord, ExtendedKeys::Off),
                "{modifier:?}-x: a classic run keeps today's ownership"
            );
        }
        assert!(text_field_owns_key(
            KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
            ExtendedKeys::On
        ));
    }

    #[test]
    fn center_typing_owns_typing_keys_and_leaves_the_chords_to_dux() {
        // Typing-owned: these forward into the agent's PTY when the minimized
        // center pane is typeable.
        for key in [
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Home, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::End, KeyModifiers::NONE),
            // The one deliberate chord exception: Ctrl+c interrupts the agent.
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            assert!(
                center_typing_owns_key(&key, TabKey::MovesPanes, ExtendedKeys::Off),
                "{key:?} types into the agent"
            );
        }
        // Chords belong to dux: these keep resolving through the bindings.
        for key in [
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT),
            // Extra modifiers on Ctrl+c turn it back into a dux-side chord.
            KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ),
        ] {
            assert!(
                !center_typing_owns_key(&key, TabKey::MovesPanes, ExtendedKeys::Off),
                "{key:?} reaches the bindings"
            );
        }
        // With extended keys, Super, Hyper and Meta make a chord like Ctrl and
        // Alt do; in a classic run they still type, as before.
        for modifier in [KeyModifiers::SUPER, KeyModifiers::HYPER, KeyModifiers::META] {
            let chord = KeyEvent::new(KeyCode::Char('x'), modifier);
            assert!(
                !center_typing_owns_key(&chord, TabKey::MovesPanes, ExtendedKeys::On),
                "{modifier:?}-x is dux's"
            );
            assert!(
                center_typing_owns_key(&chord, TabKey::MovesPanes, ExtendedKeys::Off),
                "{modifier:?}-x types in a classic run"
            );
        }
        assert!(center_typing_owns_key(
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            TabKey::MovesPanes,
            ExtendedKeys::On
        ));
    }

    /// `tab_reaches_agent` moves exactly Tab and its two shift spellings across
    /// the line, and nothing else: the page keys and the other chords stay dux's
    /// in both settings.
    #[test]
    fn tab_reaches_agent_hands_over_tab_and_shift_tab_only() {
        let tabs = [
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
        ];
        for key in tabs {
            assert!(
                !center_typing_owns_key(&key, TabKey::MovesPanes, ExtendedKeys::Off),
                "{key:?} moves panes while the option is off"
            );
            assert!(
                center_typing_owns_key(&key, TabKey::ReachesAgent, ExtendedKeys::Off),
                "{key:?} types into the agent while the option is on"
            );
        }
        for key in [
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Tab, KeyModifiers::CONTROL),
        ] {
            assert!(
                !center_typing_owns_key(&key, TabKey::ReachesAgent, ExtendedKeys::Off),
                "{key:?} stays a dux chord whatever the option says"
            );
        }
    }

    /// The trap is the pane actions bound to nothing but keys the pane types,
    /// and only while the option is on: with it off, Tab still moves panes, so
    /// the same bindings are perfectly usable.
    #[test]
    fn typeable_center_traps_focus_only_when_every_pane_key_is_typed() {
        let defaults = default_bindings();
        assert!(
            !defaults.typeable_center_traps_focus(TabKey::ReachesAgent),
            "the default Ctrl-o and Ctrl-y are the way out"
        );

        let tab_only = RuntimeBindings::new(|action| match action {
            Action::FocusNext => vec![key!(tab)],
            Action::FocusPrev => vec![key!(shift - tab)],
            _ => BINDING_DEFS
                .iter()
                .find(|d| d.action == action)
                .map_or_default(|d| d.default_keys.to_vec()),
        });
        assert!(
            tab_only.typeable_center_traps_focus(TabKey::ReachesAgent),
            "with both pane actions on Tab alone, nothing moves focus off the pane"
        );
        assert!(
            !tab_only.typeable_center_traps_focus(TabKey::MovesPanes),
            "the same bindings are fine while Tab still moves panes"
        );
    }

    #[test]
    fn label_for_text_field_dialog_skips_the_suppressed_keys() {
        let bindings = default_bindings();
        // The shared default list starts with `h`, which the field types.
        assert_eq!(bindings.label_for(Action::ToggleSelection), "h");
        assert_eq!(
            bindings
                .label_for_text_field_dialog(Action::ToggleSelection)
                .as_deref(),
            Some("Tab"),
            "the hint must name the first key that still reaches the action"
        );

        // Rebound to keys the field owns entirely: no honest label exists.
        let letters_only = RuntimeBindings::new(|action| {
            if action == Action::ToggleSelection {
                vec![key!(h), key!(l)]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        assert_eq!(
            letters_only.label_for_text_field_dialog(Action::ToggleSelection),
            None
        );
    }

    #[test]
    fn lookup_finds_action_in_correct_scope() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Left),
            Some(Action::MoveDown)
        );
        assert_eq!(bindings.lookup(&key, BindingScope::Center), None);
    }

    #[test]
    fn rename_session_available_in_left_and_center() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Left),
            Some(Action::RenameSession)
        );
        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::RenameSession)
        );
    }

    #[test]
    fn lookup_plain_key_rejects_ctrl_modifier() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL);
        assert_eq!(bindings.lookup(&key, BindingScope::Left), None);
    }

    #[test]
    fn lookup_ctrl_combo_matches() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Global),
            Some(Action::OpenPalette)
        );
    }

    #[test]
    fn lookup_ctrl_close_bracket_matches() {
        let bindings = default_bindings();
        // Crossterm delivers Ctrl+] as Char('5') + CONTROL (byte 0x1D maps
        // to '5' in crossterm's parser). The normalize_ctrl_punct layer
        // should remap this so the binding fires.
        let key = KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Global),
            Some(Action::RemoveGitPane),
        );
    }

    #[test]
    fn crokey_parses_ctrl_bracket_as_real_char() {
        // Verify that crokey::parse("ctrl-]") produces Char(']') + CONTROL,
        // meaning users can write `ctrl-]` in their config file and it will
        // match after normalize_ctrl_punct remaps the crossterm event.
        let kc = crokey::parse("ctrl-]").unwrap();
        assert_eq!(kc.codes, crokey::OneToThree::One(KeyCode::Char(']')));
        assert!(kc.modifiers.contains(KeyModifiers::CONTROL));
    }

    #[test]
    fn label_for_returns_display_label() {
        let bindings = default_bindings();
        let label = bindings.label_for(Action::OpenPalette);
        assert_eq!(label, "Ctrl-p");
    }

    #[test]
    fn labels_for_joins_multiple_keys() {
        let bindings = default_bindings();
        let labels = bindings.labels_for(Action::Quit);
        assert_eq!(labels, "q/Ctrl-c");
    }

    #[test]
    fn combined_label_for_move() {
        let bindings = default_bindings();
        let label = bindings.combined_label(Action::MoveDown, Action::MoveUp);
        assert_eq!(label, "j/k");
    }

    #[test]
    fn hints_for_returns_dynamic_labels() {
        let bindings = default_bindings();
        let hints = bindings.hints_for(HintContext::LeftProject, |_| true);
        assert_ne!(hints, Vec::<(String, &str)>::new());
        // MoveDown hint should show combined j/k label
        let move_hint = hints.iter().find(|(_, desc)| *desc == "Move");
        assert!(move_hint.is_some());
        assert_eq!(move_hint.unwrap().0, "j/k");
    }

    /// The standalone-agent action is reachable from the agents pane and from
    /// inside the project chooser. The defaults are a flat cross product, so
    /// each key fires in both scopes; what matters is that a bare letter works
    /// where a list is being walked and the chord works where a filter is being
    /// typed.
    #[test]
    fn new_standalone_agent_is_bound_in_the_left_pane_and_the_project_chooser() {
        let bindings = default_bindings();
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            for scope in [BindingScope::Left, BindingScope::ProjectChooser] {
                assert_eq!(
                    bindings.lookup(&key, scope),
                    Some(Action::NewStandaloneAgent),
                    "{key:?} must reach the standalone agent in {scope:?}"
                );
            }
        }
    }

    /// The chooser gets a scope of its own rather than borrowing `Palette`,
    /// which every other picker resolves through: putting the action there
    /// would arm the key inside every one of them.
    #[test]
    fn the_standalone_key_stays_out_of_the_shared_palette_scope() {
        let bindings = default_bindings();
        for key in [
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
        ] {
            assert_ne!(
                bindings.lookup(&key, BindingScope::Palette),
                Some(Action::NewStandaloneAgent),
                "{key:?} must not fire in every Palette-scoped modal"
            );
        }
    }

    /// The two labels the surfaces name: the agents-pane footer takes the first
    /// key, and the chooser's footer, whose filter owns the letters, takes the
    /// first key that filter does NOT swallow.
    #[test]
    fn the_standalone_labels_follow_the_surface_that_names_them() {
        let bindings = default_bindings();
        assert_eq!(bindings.label_for(Action::NewStandaloneAgent), "s");
        assert_eq!(
            bindings.label_for_text_field_dialog(Action::NewStandaloneAgent),
            Some("Ctrl-s".to_string())
        );
    }

    /// A rebinding that leaves only keys the filter types must leave the
    /// chooser's footer with nothing to name, rather than naming a key that
    /// types a character.
    #[test]
    fn a_letters_only_rebinding_leaves_the_chooser_footer_no_label() {
        let bindings = RuntimeBindings::new(|action| {
            if action == Action::NewStandaloneAgent {
                vec![key!(s)]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        assert_eq!(
            bindings.label_for_text_field_dialog(Action::NewStandaloneAgent),
            None
        );
    }

    /// The chooser scope is a real scope: diagnostics iterate `ALL`, so a scope
    /// missing from it is invisible to every conflict report.
    #[test]
    fn the_project_chooser_scope_is_listed_and_named() {
        assert!(BindingScope::ALL.contains(&BindingScope::ProjectChooser));
        assert_eq!(
            BindingScope::ProjectChooser.display_name(),
            "Project chooser"
        );
    }

    /// The help overlay is built from the `BindingDef`, independently of the
    /// config template's core `help_section`, so both have to be right.
    #[test]
    fn the_help_overlay_lists_the_standalone_agent_under_the_projects_pane() {
        let bindings = default_bindings();
        let sections = bindings.help_sections();
        let (_, entries) = sections
            .iter()
            .find(|(name, _)| *name == "Projects pane")
            .expect("the Projects pane section exists");
        assert!(
            entries.iter().any(|(label, desc)| label == "s/Ctrl-s"
                && desc == "Start a standalone agent in a folder you choose"),
            "got {entries:?}"
        );
    }

    /// The chooser's handler asks its own scope and then falls through to
    /// `Palette`, so a key bound in both is shadowed at runtime with nothing
    /// said. The detector has to see that ladder, even though no binding lists
    /// both scopes.
    #[test]
    fn a_rebinding_onto_the_choosers_palette_fallback_is_reported() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("new_standalone_agent".to_string(), vec!["/".to_string()]);
        let conflicts = detect_conflicts(&keys);
        let reported: Vec<&KeyConflict> = conflicts
            .iter()
            .filter(|c| {
                (c.action_a == "new_standalone_agent" && c.action_b == "search_toggle")
                    || (c.action_a == "search_toggle" && c.action_b == "new_standalone_agent")
            })
            .collect();
        assert!(
            !reported.is_empty(),
            "the shadowed search key must be reported, got: {conflicts:?}"
        );
        for conflict in reported {
            assert_eq!(conflict.key_label, "/", "got {conflict:?}");
            // The message names the surface the user can actually see, which is
            // the chooser. "Command palette" would send them looking at a modal
            // where nothing is wrong.
            assert_eq!(
                conflict.scope,
                BindingScope::ProjectChooser,
                "got {conflict:?}"
            );
        }
    }

    /// The action's config id is real: a user who writes it under `[keys]` gets
    /// their key instead of the defaults, in both of its scopes.
    #[test]
    fn new_standalone_agent_round_trips_through_the_config_id() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings.insert(
            "new_standalone_agent".to_string(),
            vec!["ctrl-y".to_string()],
        );
        let resolved = resolve_keys(&keys);
        let (_, combos, scopes) = resolved
            .iter()
            .find(|(action, _, _)| *action == Action::NewStandaloneAgent)
            .expect("the action must be in the resolved table");
        assert_eq!(combos, &vec![key!(ctrl - y)]);
        assert!(scopes.contains(&BindingScope::Left));
        assert!(scopes.contains(&BindingScope::ProjectChooser));
    }

    #[test]
    fn open_current_pr_key_is_center_pane_only() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);

        assert_eq!(
            bindings.lookup(&key, BindingScope::Center),
            Some(Action::OpenCurrentPullRequest)
        );
        assert_ne!(
            bindings.lookup(&key, BindingScope::Left),
            Some(Action::OpenCurrentPullRequest)
        );
        assert_ne!(
            bindings.lookup(&key, BindingScope::Files),
            Some(Action::OpenCurrentPullRequest)
        );
        assert_ne!(
            bindings.lookup(&key, BindingScope::Interactive),
            Some(Action::OpenCurrentPullRequest)
        );
    }

    /// The step key is the agent pane's alone: fullscreen sends its byte to
    /// the agent, where Ctrl-n is readline's next-history.
    #[test]
    fn next_pull_request_is_the_agent_panes_ctrl_n_and_fullscreen_leaves_it_to_the_agent() {
        let bindings = default_bindings();
        let ctrl_n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert_eq!(
            bindings.lookup(&ctrl_n, BindingScope::Center),
            Some(Action::NextPullRequest)
        );
        assert_eq!(bindings.lookup(&ctrl_n, BindingScope::Interactive), None);
        assert_eq!(
            bindings.interactive_byte_patterns().match_sequence(&[0x0e]),
            None,
            "fullscreen must not intercept the Ctrl-n byte"
        );
    }

    /// A config written before a newer default existed and already giving its
    /// key to another action that meets it loads: the config passes the start
    /// check, the new default starts unbound and says how to bind it, and the
    /// user's own binding keeps its key.
    #[test]
    fn a_newer_default_steps_aside_for_an_explicit_binding_on_its_key() {
        let shift_j = KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT);
        let ctrl_n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
        let plain_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        for (holder, bound, key, scope, holder_action, late, late_name) in [
            (
                "reconnect_agent",
                &["ctrl-t"][..],
                ctrl_t,
                BindingScope::Center,
                Action::ReconnectAgent,
                Action::CycleTerminalLayout,
                "cycle_terminal_layout",
            ),
            (
                "next_tab",
                &["ctrl-n"][..],
                ctrl_n,
                BindingScope::Center,
                Action::NextTab,
                Action::NextPullRequest,
                "next_pull_request",
            ),
            (
                "move_down",
                &["j", "down", "shift-j"][..],
                shift_j,
                BindingScope::PullRequestList,
                Action::MoveDown,
                Action::PullRequestMoveDown,
                "pull_request_move_down",
            ),
            (
                "search_toggle",
                &["a"][..],
                plain_a,
                BindingScope::Palette,
                Action::SearchToggle,
                Action::PullRequestsAttach,
                "pull_requests_attach",
            ),
        ] {
            let mut keys = crate::config::KeysConfig::default();
            keys.bindings.insert(
                holder.to_string(),
                bound.iter().map(ToString::to_string).collect(),
            );

            assert_eq!(crate::config::validate_keys(&keys), Ok(()), "{holder}");
            let bindings = RuntimeBindings::from_keys_config(&keys);
            assert_eq!(
                bindings.lookup(&key, scope),
                Some(holder_action),
                "{holder}"
            );
            assert_eq!(bindings.label_for(late), "", "{holder}");
            let warnings = late_default_warnings(&keys);
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(
                warnings[0].contains(late_name) && warnings[0].contains(holder),
                "{warnings:?}"
            );
        }

        // The user binding the step key there too is a collision they made.
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("next_tab".to_string(), vec!["ctrl-n".to_string()]);
        keys.bindings
            .insert("next_pull_request".to_string(), vec!["ctrl-n".to_string()]);
        assert!(!detect_conflicts(&keys).is_empty());
        assert_eq!(late_default_warnings(&keys), Vec::<String>::new());
    }

    /// A binding of Ctrl-n where the agent pane never looks is no collision,
    /// so the default keeps its key.
    #[test]
    fn a_newer_default_keeps_its_key_beside_a_binding_in_another_pane() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("move_down".to_string(), vec!["ctrl-n".to_string()]);
        assert_eq!(
            RuntimeBindings::from_keys_config(&keys).label_for(Action::NextPullRequest),
            "Ctrl-n"
        );
        assert_eq!(late_default_warnings(&keys), Vec::<String>::new());
    }

    /// The help overlay names the layout key, and typing in interactive mode
    /// keeps Ctrl-t for the child.
    #[test]
    fn the_layout_key_is_in_the_help_and_never_taken_from_a_typing_child() {
        let sections = default_bindings().help_sections();
        assert!(
            sections.iter().any(|(name, rows)| *name == "Agent pane"
                && rows.iter().any(|(_, text)| text.contains("terminal dock"))),
            "{sections:?}"
        );
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert_eq!(
            default_bindings().lookup(&ctrl_t, BindingScope::Interactive),
            None
        );
    }

    /// The agent pane's layout key is Ctrl-t, and Ctrl-e is left to the agent:
    /// it is end-of-line in readline and the external-editor key in Claude
    /// Code, so no default anywhere in the pane may take it.
    #[test]
    fn the_layout_key_is_ctrl_t_and_ctrl_e_reaches_the_agent() {
        let bindings = default_bindings();
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(
            bindings.lookup(&ctrl_t, BindingScope::Center),
            Some(Action::CycleTerminalLayout)
        );
        assert_eq!(bindings.label_for(Action::CycleTerminalLayout), "Ctrl-t");
        for scope in [BindingScope::Center, BindingScope::Interactive] {
            assert_eq!(bindings.lookup(&ctrl_e, scope), None, "{scope:?}");
        }
        assert_eq!(
            bindings.interactive_byte_patterns().match_sequence(&[0x05]),
            None,
            "fullscreen must not intercept the Ctrl-e byte"
        );
        assert!(
            detect_conflicts(&crate::config::KeysConfig::default()).is_empty(),
            "the defaults must not collide"
        );
    }

    #[test]
    fn help_sections_produces_valid_sections() {
        let bindings = default_bindings();
        let sections = bindings.help_sections();
        assert_ne!(sections, Vec::<(&str, Vec<(String, String)>)>::new());
        let section_names: Vec<_> = sections.iter().map(|(n, _)| *n).collect();
        assert!(section_names.contains(&"Global"));
        assert!(section_names.contains(&"Projects pane"));
    }

    /// An action that ships with no default key but still carries a help entry
    /// (`SelectTab4`) must not render a broken row with an empty key badge:
    /// `help_sections` skips label-less entries.
    #[test]
    fn help_sections_skips_unbound_actions_instead_of_rendering_empty_keys() {
        let bindings = default_bindings();
        assert_eq!(
            bindings.labels_for(Action::SelectTab4),
            "",
            "fixture: select_tab_4 ships unbound (Ctrl-4 is Ctrl-\\ under the legacy protocol)"
        );
        for (section, entries) in bindings.help_sections() {
            for (label, desc) in entries {
                assert!(
                    !label.is_empty(),
                    "help section {section:?} rendered an empty key label for {desc:?}"
                );
            }
        }
    }

    fn tab_number_row(bindings: &RuntimeBindings) -> (String, String) {
        bindings
            .help_sections()
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .find(|(_, desc)| desc.starts_with("Focus tab by number"))
            .expect("the agent pane help carries a tab-number row")
    }

    /// The tab-number row names the keys the bindings hold and the tab
    /// numbers that have none, so it stays true after a rebind.
    #[test]
    fn help_tab_number_row_names_the_unbound_tabs_and_follows_a_rebind() {
        let defaults = default_bindings();
        let (label, desc) = tab_number_row(&defaults);
        let bound: Vec<Action> = SELECT_TAB_ACTIONS
            .into_iter()
            .filter(|a| !defaults.labels_for(*a).is_empty())
            .collect();
        assert_eq!(
            label,
            bound
                .iter()
                .map(|a| defaults.labels_for(*a))
                .collect::<Vec<_>>()
                .join("/")
        );
        assert!(desc.contains("select_tab_N"), "{desc}");

        let all_bound = RuntimeBindings::new(|action| {
            SELECT_TAB_ACTIONS
                .iter()
                .position(|a| *a == action)
                .map_or_default(|i| vec![crokey::parse(&format!("alt-{}", i + 1)).unwrap()])
        });
        let (label, desc) = tab_number_row(&all_bound);
        assert_eq!(
            label,
            "Alt-1/Alt-2/Alt-3/Alt-4/Alt-5/Alt-6/Alt-7/Alt-8/Alt-9"
        );
        assert_eq!(
            desc,
            "Focus tab by number (a dock terminal while the dock has focus)"
        );
    }

    /// With no tab key bound at all the row still says how to bind one.
    #[test]
    fn help_tab_number_row_stays_when_no_tab_key_is_bound() {
        let none_bound = RuntimeBindings::new(|action| {
            if SELECT_TAB_ACTIONS.contains(&action) {
                Vec::new()
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        let (label, desc) = tab_number_row(&none_bound);
        assert_ne!(label, "");
        assert!(
            desc.contains("1-9") && desc.contains("select_tab_N"),
            "{desc}"
        );
    }

    #[test]
    fn number_runs_collapses_runs_of_three_or_more() {
        assert_eq!(number_runs(&[1, 2, 3, 4, 5, 8, 9]), "1-5, 8, 9");
        assert_eq!(number_runs(&[2, 4, 5]), "2, 4, 5");
    }

    fn palette_names<'a>(bindings: &[&'a RuntimeBinding]) -> Vec<&'a str> {
        bindings
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect()
    }

    #[test]
    fn palette_matches_puts_a_reordered_query_in_the_second_tier() {
        let bindings = default_bindings();
        let matches = bindings.palette_matches("new tab");
        assert!(
            matches.direct.is_empty(),
            "`new tab` is not a contiguous phrase anywhere: {:?}",
            palette_names(&matches.direct)
        );
        assert_eq!(palette_names(&matches.other), vec!["new-agent-tab"]);
    }

    #[test]
    fn palette_matches_never_repeats_a_direct_hit_in_the_second_tier() {
        let bindings = default_bindings();
        let matches = bindings.palette_matches("sort agents");
        assert!(
            palette_names(&matches.direct).contains(&"sort-agents"),
            "the phrase tier must still own this one: {:?}",
            palette_names(&matches.direct)
        );
        assert!(
            !palette_names(&matches.other).contains(&"sort-agents"),
            "a direct hit must not be repeated in the second tier"
        );
    }

    #[test]
    fn palette_matches_has_no_second_tier_for_an_empty_or_single_word_query() {
        let bindings = default_bindings();
        let empty = bindings.palette_matches("");
        assert!(!empty.direct.is_empty());
        assert!(
            empty.other.is_empty(),
            "an empty query lists everything once"
        );

        // A single token that already appears as a substring is never
        // demoted: the phrase tier owns it and the second tier stays empty.
        for query in ["agent", "wor", "pr", "toggle"] {
            let matches = bindings.palette_matches(query);
            assert!(
                matches.other.is_empty(),
                "single-token query {query:?} produced a second tier: {:?}",
                palette_names(&matches.other)
            );
        }
    }

    #[test]
    fn a_single_word_reaches_the_second_tier_through_an_apostrophe() {
        // The two tiers tokenize differently and that gap is deliberate: the
        // scorer drops apostrophes, so `agents` finds the descriptions that
        // say `agent's`, which the phrase tier cannot see.
        let bindings = default_bindings();
        let matches = bindings.palette_matches("agents");
        assert!(
            palette_names(&matches.direct).contains(&"sort-agents"),
            "the plural is a substring of several names, so the phrase tier \
             still leads: {:?}",
            palette_names(&matches.direct)
        );
        assert_eq!(
            palette_names(&matches.other),
            vec![
                "make-first-tab",
                "rerun-startup-command-on-agent",
                "copy-path",
                "open-worktree",
                "open-worktree-with",
                "show-terminal",
                "pull-requests",
                "recreate-working-copy",
                "new-terminal-for-agent",
                "agent-info",
                "refresh-changes",
            ]
        );
    }

    #[test]
    fn filtered_palette_is_both_tiers_flattened_in_order() {
        let bindings = default_bindings();
        let matches = bindings.palette_matches("agent tab");
        let mut expected = palette_names(&matches.direct);
        expected.extend(palette_names(&matches.other));
        assert_eq!(
            palette_names(&bindings.filtered_palette("agent tab")),
            expected
        );
        assert!(
            !matches.direct.is_empty() && !matches.other.is_empty(),
            "fixture must exercise both tiers"
        );
    }

    #[test]
    fn filtered_palette_returns_all_when_empty() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("");
        assert!(results.len() >= 2); // at least delete-project and remove-project
    }

    #[test]
    fn filtered_palette_filters_by_name() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("toggle");
        // A filter that matched nothing would satisfy the "every row matches"
        // check below, so pin what the query must FIND before checking that it
        // found nothing else.
        let names: Vec<&str> = results.iter().filter_map(|b| b.palette_name).collect();
        assert!(
            names.contains(&"toggle-sidebar") && names.contains(&"toggle-git-pane"),
            "the toggle commands must be among the matches: {names:?}"
        );
        assert!(results.iter().all(|b| {
            b.palette_name.unwrap().contains("toggle")
                || b.palette_description
                    .unwrap()
                    .to_lowercase()
                    .contains("toggle")
        }));
    }

    #[test]
    fn normalize_palette_match_collapses_separators() {
        assert_eq!(normalize_palette_match(""), "");
        assert_eq!(normalize_palette_match("   "), "");
        assert_eq!(normalize_palette_match("---"), "");
        assert_eq!(
            normalize_palette_match("open-current-pr"),
            "open-current-pr"
        );
        assert_eq!(
            normalize_palette_match("open current pr"),
            "open-current-pr"
        );
        assert_eq!(
            normalize_palette_match("  open   current\tpr  "),
            "open-current-pr"
        );
        assert_eq!(normalize_palette_match("Fork Agent"), "fork-agent");
        // Mixed dashes and spaces collapse to a single separator each.
        assert_eq!(normalize_palette_match("a - b -- c"), "a-b-c");
    }

    #[test]
    fn filtered_palette_treats_spaces_as_dashes_in_query() {
        // Users often type natural-language queries with spaces (e.g. "open current pr")
        // instead of typing the dashed command name verbatim. The palette should still
        // match the underlying command name "open-current-pr".
        let bindings = default_bindings();

        let results = bindings.filtered_palette("open current pr");
        let names: Vec<&str> = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect();
        assert!(
            names.contains(&"open-current-pr"),
            "expected 'open-current-pr' in results, got {names:?}"
        );

        let results = bindings.filtered_palette("change agent provider");
        let names: Vec<&str> = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect();
        assert!(
            names.contains(&"change-agent-provider"),
            "expected 'change-agent-provider' in results, got {names:?}"
        );

        // Multiple/leading/trailing whitespace should not break matching.
        let results = bindings.filtered_palette("  fork   agent  ");
        let names: Vec<&str> = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect();
        assert!(
            names.contains(&"fork-agent"),
            "expected 'fork-agent' in results, got {names:?}"
        );

        // Existing dashed-input behavior must still work.
        let results = bindings.filtered_palette("open-current-pr");
        let names: Vec<&str> = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect();
        assert!(
            names.contains(&"open-current-pr"),
            "expected dashed query to still match, got {names:?}"
        );
    }

    #[test]
    fn filtered_palette_includes_companion_terminal_commands() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("terminal");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"show-terminal"));
    }

    #[test]
    fn filtered_palette_includes_fork_agent_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("fork");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"fork-agent"));
    }

    #[test]
    fn filtered_palette_includes_new_agent_from_pr_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("pr");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"new-agent-from-pr"));
    }

    #[test]
    fn filtered_palette_includes_change_agent_provider_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("provider");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"change-agent-provider"));
        assert!(names.contains(&"change-default-provider"));
        assert!(names.contains(&"change-project-default-provider"));
    }

    #[test]
    fn provider_palette_descriptions_clarify_scope() {
        let bindings = default_bindings();
        let global = bindings
            .filtered_palette("change-default-provider")
            .into_iter()
            .find(|binding| binding.palette_name == Some("change-default-provider"))
            .expect("global provider palette entry");
        assert_eq!(
            global.palette_description,
            Some(
                "Change the global default provider for new agents in projects without a project-specific override"
            )
        );

        let project = bindings
            .filtered_palette("change-project-default-provider")
            .into_iter()
            .find(|binding| binding.palette_name == Some("change-project-default-provider"))
            .expect("project provider palette entry");
        assert_eq!(
            project.palette_description,
            Some(
                "Change the selected project's default provider for future agents in that project only"
            )
        );
    }

    #[test]
    fn filtered_palette_includes_kill_running_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("kill");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"kill-running"));
    }

    /// The per-agent shutdown request is reachable by typing what it is called,
    /// and it says what the wait is about rather than just "detach", which does
    /// not read as "close" everywhere.
    #[test]
    fn filtered_palette_includes_detach_agent_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("detach-agent");
        let entry = results
            .iter()
            .find(|binding| binding.palette_name == Some("detach-agent"))
            .expect("detach-agent is listed");
        let description = entry.palette_description.expect("a description");
        assert!(description.contains("shut down"), "{description}");
        assert!(description.contains("shutdown timeout"), "{description}");
        assert!(description.contains("Detached"), "{description}");
        // Palette-only: no default key, so it takes none from anybody.
        assert!(
            entry.keys.is_empty(),
            "detach-agent must not claim a default key"
        );
    }

    #[test]
    fn filtered_palette_includes_resource_monitor_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("resource");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"resource-monitor"));
    }

    #[test]
    fn filtered_palette_includes_reload_config_command() {
        let bindings = default_bindings();
        let results = bindings.filtered_palette("reload");
        let names = results
            .iter()
            .filter_map(|binding| binding.palette_name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"reload-config"));
    }

    #[test]
    fn resource_monitor_config_name_round_trip() {
        assert_eq!(Action::ResourceMonitor.config_name(), "resource_monitor");
    }

    // EXHAUSTIVENESS PIN: the core registry
    // (`dux_core::palette::PALETTE_COMMANDS`) is the single source of truth for
    // palette command names and descriptions. Every core command must:
    //   1. join to a BINDING_DEFS entry by Action (so the TUI can attach
    //      keybindings and dispatch), and
    //   2. surface in the runtime palette listing with byte-identical name and
    //      description.
    // Conversely, the runtime palette listing must contain exactly the core
    // commands, no more and no less. This makes name/description parity true by
    // construction: adding or renaming a palette command in the core registry
    // without a matching action fails this gate.
    #[test]
    fn palette_listing_matches_core_registry() {
        use dux_core::palette;

        let bindings = default_bindings();
        let listed: std::collections::HashMap<&str, &str> = bindings
            .bindings
            .iter()
            .filter_map(|b| Some((b.palette_name?, b.palette_description?)))
            .collect();

        for cmd in palette::PALETTE_COMMANDS {
            assert!(
                BINDING_DEFS.iter().any(|d| d.action == cmd.action),
                "core palette command \"{}\" has no BINDING_DEFS entry to join on",
                cmd.name
            );
            let desc = listed.get(cmd.name).unwrap_or_else(|| {
                panic!(
                    "core palette command \"{}\" is missing from the runtime \
                     palette listing",
                    cmd.name
                )
            });
            assert_eq!(
                *desc, cmd.description,
                "palette description drift for \"{}\"",
                cmd.name
            );
        }

        // The listing contains nothing the core registry didn't surface.
        assert_eq!(
            listed.len(),
            palette::PALETTE_COMMANDS.len(),
            "the runtime palette listing has entries not present in the core \
             registry"
        );
    }

    /// The three actions whose ONLY palette row was a web-palette row keep their
    /// `BindingDef` but lose the row. Both halves matter:
    ///
    /// - No registry row: the web has no palette to surface them in, and the TUI
    ///   never listed them (their surface was `Web`), so a row would be dead
    ///   weight that the TUI palette would now wrongly list.
    /// - Keeps its `BindingDef`: `config.rs::validate_keys` rejects any `[keys]`
    ///   action name absent from `BINDING_DEFS`, so removing these would turn an
    ///   existing user's `edit_config = ["ctrl-e"]` into a hard config error.
    ///   They stay inert exactly as they are today (no keys, no scopes, no help).
    #[test]
    fn web_only_palette_rows_are_gone_but_their_actions_remain_bindable() {
        for action in [
            Action::EditConfig,
            Action::RenameWebInstance,
            Action::ToggleCopyOnSelect,
        ] {
            assert!(
                dux_core::palette::find_by_action(action).is_none(),
                "{action:?} should have no palette registry row"
            );
            assert!(
                BINDING_DEFS.iter().any(|d| d.action == action),
                "{action:?} must keep its BINDING_DEFS entry or config.rs's \
                 validate_keys would reject a user config that binds it"
            );
        }
    }

    /// The TUI palette's command set, sorted, kept by hand.
    const EXPECTED_PALETTE_COMMANDS: [&str; 91] = [
        "add-project",
        "add-terminal-tab",
        "agent-info",
        "change-agent-provider",
        "change-default-provider",
        "change-project-base-branch",
        "change-project-default-provider",
        "change-theme",
        "checkout-project-default-branch",
        "clear-status-line",
        "clone-project",
        "close-tab",
        "close-terminal",
        "close-terminal-row",
        "configure-global-env",
        "configure-project-env",
        "configure-startup-command",
        "copy-path",
        "cycle-terminal-layout",
        "delete-agent",
        "delete-project",
        "detach-agent",
        "edit-macros",
        "filter-agents",
        "force-reconnect-agent",
        "force-redraw",
        "fork-agent",
        "help",
        "input-debugging",
        "kill-running",
        "make-first-tab",
        "manage-projects",
        "manage-worktrees",
        "move-agent-bottom",
        "move-agent-down",
        "move-agent-top",
        "move-agent-up",
        "move-tab-left",
        "move-tab-right",
        "move-terminal-bottom",
        "move-terminal-down",
        "move-terminal-top",
        "move-terminal-up",
        "new-agent",
        "new-agent-from-pr",
        "new-agent-from-worktree",
        "new-agent-tab",
        "new-standalone-agent",
        "new-standalone-terminal",
        "new-terminal-for-agent",
        "new-terminal-for-project",
        "open-current-pr",
        "open-worktree",
        "open-worktree-with",
        "pull-project",
        "pull-requests",
        "read-startup-command-logs",
        "recheck-github",
        "reconnect-agent",
        "recreate-working-copy",
        "refresh-changes",
        "reload-config",
        "remove-project",
        "rename-agent",
        "rerun-startup-command-on-agent",
        "resource-monitor",
        "set-tailscale-mode",
        "show-agent",
        "show-release-notes",
        "show-terminal",
        "show-welcome-screen",
        "sort-agents",
        "start-background-server",
        "start-web-server",
        "stop-agent-tab",
        "stop-background-server",
        "toggle-agent-auto-reopen",
        "toggle-always-show-tabs",
        "toggle-diff-line-numbers",
        "toggle-git-pane",
        "toggle-github-integration",
        "toggle-hide-finished-prs",
        "toggle-nerd-font-icons",
        "toggle-pr-banner-position",
        "toggle-project",
        "toggle-project-auto-reopen-agents",
        "toggle-randomized-pet-name-default",
        "toggle-remove-git-pane",
        "toggle-sidebar",
        "toggle-tab-to-agent",
        "view-server-log",
    ];

    /// THE "TUI PALETTE IS UNCHANGED" PIN.
    ///
    /// The exact set of commands the `Ctrl-p` palette lists, captured from the
    /// registry as it stood BEFORE `PaletteSurface` was removed (when the
    /// listing was `find_by_action(..).filter(|c| c.surface.in_tui())`). The
    /// surface collapse dropped only the three Web-only rows, which `in_tui()`
    /// already filtered out of this listing, so this list had to survive the
    /// refactor byte-for-byte.
    ///
    /// This is a deliberate hand-maintained list, NOT derived from
    /// `PALETTE_COMMANDS`: a derived list would tautologically agree with any
    /// registry edit and prove nothing. Adding or removing a TUI palette
    /// command is a real user-facing change: update this list in the same
    /// commit, on purpose.
    #[test]
    fn tui_palette_listing_is_the_expected_command_set() {
        let bindings = default_bindings();
        let mut listed: Vec<&str> = bindings
            .bindings
            .iter()
            .filter_map(|b| b.palette_name)
            .collect();
        listed.sort_unstable();

        let expected = EXPECTED_PALETTE_COMMANDS;

        assert_eq!(
            listed, expected,
            "the TUI command palette's listing changed. The web app menu is a \
             SEPARATE surface (crates/dux-web/web/src/lib/appMenu.ts) and must \
             never move this list. If this change is a deliberate TUI palette \
             addition/removal, update `expected` here in the same commit."
        );
    }

    #[test]
    fn left_scope_resolves_t_to_show_terminal() {
        let bindings = default_bindings();
        let t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&t, BindingScope::Left),
            Some(Action::ShowTerminal)
        );
    }

    #[test]
    fn left_scope_resolves_f_to_fork_agent() {
        let bindings = default_bindings();
        let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&f, BindingScope::Left),
            Some(Action::ForkAgent)
        );
    }
    #[test]
    fn every_action_has_config_name() {
        // Ensure no action panics when asked for config_name
        for def in BINDING_DEFS {
            let name = def.action.config_name();
            assert_ne!(name, "");
        }
    }

    #[test]
    fn start_web_server_is_palette_only_with_no_binding() {
        let def = BINDING_DEFS
            .iter()
            .find(|d| d.action == Action::StartWebServer)
            .expect("StartWebServer must be registered in BINDING_DEFS");

        // It is a palette command with a name in the core registry…
        let palette = dux_core::palette::find_by_action(Action::StartWebServer)
            .expect("StartWebServer must expose a core palette entry");
        assert_eq!(palette.name, "start-web-server");
        assert_ne!(palette.description, "");

        // …but has no default key binding (palette-only) and no help section.
        assert!(
            def.default_keys.is_empty(),
            "StartWebServer must have no default keybinding"
        );
        assert_eq!(def.scopes, []);
        assert!(def.help.is_none());
        assert_eq!(Action::StartWebServer.config_name(), "start_web_server");

        // A default RuntimeBindings resolves no key to it in any scope.
        let bindings = default_bindings();
        assert!(
            bindings.label_for(Action::StartWebServer).is_empty(),
            "no key should be bound to StartWebServer by default"
        );

        // It shows up in the command palette listing.
        assert!(
            bindings
                .filtered_palette("")
                .iter()
                .any(|b| b.palette_name == Some("start-web-server")),
            "StartWebServer must appear in the command palette"
        );
    }

    #[test]
    fn format_key_display_uses_title_case_modifiers() {
        let kc = key!(ctrl - p);
        assert_eq!(format_key(kc), "Ctrl-p");

        let kc2 = key!(enter);
        assert_eq!(format_key(kc2), "Enter");

        let kc3 = key!(space);
        assert_eq!(format_key(kc3), "Space");
    }

    #[test]
    fn format_key_for_config_is_all_lowercase() {
        assert_eq!(format_key_for_config(key!(ctrl - p)), "ctrl-p");
        assert_eq!(format_key_for_config(key!(shift - tab)), "shift-tab");
        assert_eq!(format_key_for_config(key!(enter)), "enter");
    }

    #[test]
    fn pane_chords_move_focus_in_the_global_scope() {
        let bindings = default_bindings();
        for (key, action) in [
            (
                KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
                Action::FocusNext,
            ),
            (
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                Action::FocusPrev,
            ),
        ] {
            assert_eq!(
                bindings.lookup(&key, BindingScope::Global),
                Some(action),
                "{key:?} must move panes"
            );
        }
    }

    /// The legacy keyboard protocol has no Ctrl-i: the byte it sends is Tab.
    /// A default bound to a chord spelling of that byte never fires and shadows
    /// whatever Tab is bound to, so every default that encodes to `0x09` must
    /// be spelled `tab`.
    #[test]
    fn every_default_encoding_to_tabs_byte_is_spelled_tab() {
        assert_eq!(
            key_combination_to_bytes(&key!(ctrl - i)),
            Some(vec![0x09]),
            "Ctrl-i is Tab on the wire"
        );
        for def in BINDING_DEFS {
            for key in def.default_keys {
                if key_combination_to_bytes(key) == Some(vec![0x09]) {
                    assert!(
                        matches!(key.codes, crokey::OneToThree::One(KeyCode::Tab)),
                        "{:?} defaults to {}, which the terminal delivers as Tab",
                        def.action,
                        format_key_for_config(*key)
                    );
                }
            }
        }
    }

    #[test]
    fn lookup_shift_tab_matches_backtab() {
        let bindings = default_bindings();
        // Crossterm sends BackTab with SHIFT for shift-tab
        let key = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Global),
            Some(Action::FocusPrev),
            "shift-tab (BackTab) should match FocusPrev"
        );
    }

    #[test]
    fn lookup_shift_tab_matches_dialog_toggle_selection() {
        let bindings = default_bindings();
        let key = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(
            bindings.lookup(&key, BindingScope::Dialog),
            Some(Action::ToggleSelection),
            "shift-tab (BackTab) should match ToggleSelection in dialogs"
        );
    }

    #[test]
    fn new_actions_are_in_binding_defs() {
        let actions_in_defs: Vec<Action> = BINDING_DEFS.iter().map(|d| d.action).collect();
        assert!(actions_in_defs.contains(&Action::CloseOverlay));
        assert!(actions_in_defs.contains(&Action::ResizeGrow));
        assert!(actions_in_defs.contains(&Action::StageUnstage));
        assert!(actions_in_defs.contains(&Action::ExitCommitInput));
        assert!(actions_in_defs.contains(&Action::PushToRemote));
        assert!(actions_in_defs.contains(&Action::AddCurrentDir));
        assert!(actions_in_defs.contains(&Action::ExitPathEditorOnProjectAdd));
        assert!(actions_in_defs.contains(&Action::SearchFiles));
        assert!(actions_in_defs.contains(&Action::SearchNext));
        assert!(actions_in_defs.contains(&Action::ForceRedraw));
    }

    #[test]
    fn files_scope_resolves_slash_to_search_toggle() {
        let bindings = default_bindings();
        let slash = KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&slash, BindingScope::Files),
            Some(Action::SearchFiles)
        );
    }

    #[test]
    fn files_scope_resolves_n_to_search_next() {
        let bindings = default_bindings();
        let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&n, BindingScope::Files),
            Some(Action::SearchNext)
        );
    }

    #[test]
    fn every_keyed_binding_has_help_entry() {
        // Every BindingDef that has keys assigned should have a help entry,
        // so it appears in the help overlay. MoveUp is the sole exception
        // because it's shown via MoveDown's combined "j/k" label.
        for def in BINDING_DEFS {
            // SelectTab2..9 are shown via SelectTab1's combined "Focus tab 1-9"
            // label, mirroring how MoveUp rides MoveDown's "j/k" label.
            if def.default_keys.is_empty()
                || def.action == Action::MoveUp
                || matches!(
                    def.action,
                    Action::SelectTab2
                        | Action::SelectTab3
                        | Action::SelectTab4
                        | Action::SelectTab5
                        | Action::SelectTab6
                        | Action::SelectTab7
                        | Action::SelectTab8
                        | Action::SelectTab9
                )
            {
                continue;
            }
            assert!(
                def.help.is_some(),
                "Action {:?} has keys but no help entry. Add help: Some(HelpEntry {{ ... }})",
                def.action,
            );
        }
    }

    // ── normalize_key_string tests ──────────────────────────────────────

    #[test]
    fn normalize_key_string_bare_uppercase() {
        assert_eq!(normalize_key_string("P"), "shift-p");
        assert_eq!(normalize_key_string("G"), "shift-g");
        assert_eq!(normalize_key_string("A"), "shift-a");
    }

    #[test]
    fn normalize_key_string_lowercase_unchanged() {
        assert_eq!(normalize_key_string("p"), "p");
        assert_eq!(normalize_key_string("j"), "j");
    }

    #[test]
    fn normalize_key_string_modifier_combo_unchanged() {
        assert_eq!(normalize_key_string("ctrl-p"), "ctrl-p");
        assert_eq!(normalize_key_string("ctrl-shift-p"), "ctrl-shift-p");
    }

    #[test]
    fn normalize_key_string_shift_letter_unchanged() {
        assert_eq!(normalize_key_string("shift-p"), "shift-p");
    }

    #[test]
    fn normalize_key_string_special_keys_unchanged() {
        assert_eq!(normalize_key_string("enter"), "enter");
        assert_eq!(normalize_key_string("space"), "space");
        assert_eq!(normalize_key_string("tab"), "tab");
    }

    // ── Conflict detection tests ────────────────────────────────────────

    #[test]
    fn detect_conflicts_same_key_same_scope() {
        // Bind "x" to both toggle_project and new_agent: both are in Left scope.
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("toggle_project".to_string(), vec!["x".to_string()]);
        keys.bindings
            .insert("new_agent".to_string(), vec!["x".to_string()]);
        let conflicts = detect_conflicts(&keys);
        assert!(
            conflicts.iter().any(|c| c.key_label == "x"
                && ((c.action_a == "toggle_project" && c.action_b == "new_agent")
                    || (c.action_a == "new_agent" && c.action_b == "toggle_project"))),
            "expected conflict on 'x' between toggle_project and new_agent, got: {conflicts:?}"
        );
    }

    #[test]
    fn detect_conflicts_different_scopes_no_conflict() {
        // "enter" in Left-only vs Files-only should not conflict.
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("focus_agent".to_string(), vec!["enter".to_string()]);
        keys.bindings
            .insert("open_diff".to_string(), vec!["enter".to_string()]);
        let conflicts = detect_conflicts(&keys);
        // focus_agent is Left scope, open_diff is Files scope, so no overlap.
        let bad = conflicts.iter().any(|c| {
            (c.action_a == "focus_agent" && c.action_b == "open_diff")
                || (c.action_a == "open_diff" && c.action_b == "focus_agent")
        });
        assert!(!bad, "should not conflict across non-overlapping scopes");
    }

    #[test]
    fn detect_conflicts_plain_vs_modifier_no_conflict() {
        // "d" and "ctrl-d" in the same scope should not conflict.
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("quit".to_string(), vec!["d".to_string()]);
        keys.bindings
            .insert("toggle_project".to_string(), vec!["ctrl-d".to_string()]);
        let conflicts = detect_conflicts(&keys);
        let bad = conflicts.iter().any(|c| {
            (c.action_a == "quit" && c.action_b == "toggle_project")
                || (c.action_a == "toggle_project" && c.action_b == "quit")
        });
        assert!(
            !bad,
            "plain 'd' and 'ctrl-d' should not conflict: {conflicts:?}"
        );
    }

    /// A dialog whose body scrolls asks its own Dialog scope first and falls
    /// back to the Help scope's scroll keys, so a key bound in both is a
    /// collision the user must hear about at startup: the dialog's action wins
    /// and the scroll it also names is silently lost.
    #[test]
    fn detect_conflicts_reports_a_dialog_key_that_is_also_a_scroll_key() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings.insert(
            "close_overlay".to_string(),
            vec!["esc".to_string(), "q".to_string()],
        );
        let conflicts = detect_conflicts(&keys);
        assert!(
            conflicts.iter().any(|c| c.key_label == "q"
                && c.scope == BindingScope::Dialog
                && [c.action_a, c.action_b].contains(&"close_overlay")
                && [c.action_a, c.action_b].contains(&"scroll_to_bottom")),
            "expected close_overlay and scroll_to_bottom to collide on q in the \
             dialog scope, got: {conflicts:?}"
        );
    }

    /// Global bindings are looked up before the focused pane's, so a pane
    /// binding on a key a global action also holds never fires. A user who
    /// gives a tab-switch key the global remove-git-pane chord must hear
    /// about it at startup.
    #[test]
    fn detect_conflicts_reports_a_pane_key_a_global_binding_shadows() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("select_tab_5".to_string(), vec!["ctrl-]".to_string()]);
        let conflicts = detect_conflicts(&keys);
        assert!(
            conflicts.iter().any(|c| c.scope == BindingScope::Center
                && [c.action_a, c.action_b].contains(&"select_tab_5")
                && [c.action_a, c.action_b].contains(&"remove_git_pane")),
            "expected select_tab_5 to be reported as shadowed by remove_git_pane \
             in the agent pane, got: {conflicts:?}"
        );
    }

    /// Quit gives way to the agent and files panes when they bind its key, so
    /// it shadows nothing there, but the projects pane has no such deferral.
    #[test]
    fn detect_conflicts_reports_quit_only_where_it_does_not_defer() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("toggle_project".to_string(), vec!["q".to_string()]);
        let conflicts = detect_conflicts(&keys);
        let quit_scopes: Vec<BindingScope> = conflicts
            .iter()
            .filter(|c| [c.action_a, c.action_b].contains(&"quit"))
            .map(|c| c.scope)
            .collect();
        assert_eq!(quit_scopes, vec![BindingScope::Left], "got: {conflicts:?}");
    }

    /// Legacy terminals send Ctrl-5 as the Ctrl-] byte, which the global
    /// remove-git-pane binding holds, so the agent pane must not advertise it
    /// as a tab switch.
    #[test]
    fn ctrl_5_is_not_a_tab_switch_in_the_agent_pane() {
        let bindings = default_bindings();
        let ctrl_5 = KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL);
        assert_eq!(bindings.lookup(&ctrl_5, BindingScope::Center), None);
    }

    #[test]
    fn detect_conflicts_default_config_clean() {
        let keys = crate::config::KeysConfig::default();
        let conflicts = detect_conflicts(&keys);
        assert!(
            conflicts.is_empty(),
            "default config should have no conflicts, found: {conflicts:?}"
        );
    }

    // ── Resolution semantics tests ──────────────────────────────────────
    // These document intentional behavior for future contributors/agents.

    #[test]
    fn lookup_declaration_order_wins() {
        // Build bindings where two actions share the same key in the same scope.
        // The one declared earlier in BINDING_DEFS should win.
        let bindings = RuntimeBindings::new(|action| {
            if action == Action::MoveDown || action == Action::MoveUp {
                // Both bound to 'x' in Left scope
                vec![crokey::parse("x").unwrap()]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        // MoveDown is declared before MoveUp in BINDING_DEFS
        assert_eq!(
            bindings.lookup(&key, BindingScope::Left),
            Some(Action::MoveDown),
            "first action in BINDING_DEFS should win when keys overlap"
        );
    }

    #[test]
    fn lookup_plain_key_ignores_shift_variant() {
        // A plain 'p' binding should NOT match Shift+p.
        let bindings = RuntimeBindings::new(|action| {
            if action == Action::Quit {
                vec![crokey::parse("p").unwrap()]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        let shift_p = KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT);
        assert_ne!(
            bindings.lookup(&shift_p, BindingScope::Global),
            Some(Action::Quit),
            "plain 'p' binding should not match Shift+p"
        );
    }

    #[test]
    fn lookup_shift_key_ignores_plain() {
        // A 'shift-p' binding should NOT match plain 'p'.
        let bindings = RuntimeBindings::new(|action| {
            if action == Action::Quit {
                vec![crokey::parse("shift-p").unwrap()]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        let plain_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);
        assert_ne!(
            bindings.lookup(&plain_p, BindingScope::Global),
            Some(Action::Quit),
            "shift-p binding should not match plain p"
        );
    }

    #[test]
    fn lookup_shift_p_and_plain_p_coexist() {
        // 'p' and 'shift-p' bound to different actions should both resolve correctly.
        let bindings = RuntimeBindings::new(|action| {
            if action == Action::Quit {
                vec![crokey::parse("p").unwrap()]
            } else if action == Action::ToggleHelp {
                vec![crokey::parse("shift-p").unwrap()]
            } else {
                BINDING_DEFS
                    .iter()
                    .find(|d| d.action == action)
                    .map_or_default(|d| d.default_keys.to_vec())
            }
        });
        let plain_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE);
        let shift_p = KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT);
        assert_eq!(
            bindings.lookup(&plain_p, BindingScope::Global),
            Some(Action::Quit),
            "plain 'p' should resolve to Quit"
        );
        assert_eq!(
            bindings.lookup(&shift_p, BindingScope::Global),
            Some(Action::ToggleHelp),
            "shift-p should resolve to Help"
        );
    }

    #[test]
    fn normalized_uppercase_matches_shift() {
        // Char('P') with no modifiers should normalize identically to
        // Char('p') with SHIFT: both represent the same physical keypress.
        let upper = KeyCombination::new(KeyCode::Char('P'), KeyModifiers::NONE).normalized();
        let shift = KeyCombination::new(KeyCode::Char('p'), KeyModifiers::SHIFT).normalized();
        assert_eq!(
            upper.codes, shift.codes,
            "key codes should match after normalization"
        );
        assert_eq!(
            upper.modifiers, shift.modifiers,
            "modifiers should match after normalization"
        );
    }

    #[test]
    fn help_scope_resolves_scroll_keys() {
        let bindings = default_bindings();
        // j/k/Up/Down → MoveDown/MoveUp
        let j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        let k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE);
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&j, BindingScope::Help),
            Some(Action::MoveDown)
        );
        assert_eq!(
            bindings.lookup(&k, BindingScope::Help),
            Some(Action::MoveUp)
        );
        assert_eq!(
            bindings.lookup(&down, BindingScope::Help),
            Some(Action::MoveDown)
        );
        assert_eq!(
            bindings.lookup(&up, BindingScope::Help),
            Some(Action::MoveUp)
        );

        // PgUp/PgDn → ScrollPageUp/ScrollPageDown
        let pgup = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
        let pgdn = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&pgup, BindingScope::Help),
            Some(Action::ScrollPageUp)
        );
        assert_eq!(
            bindings.lookup(&pgdn, BindingScope::Help),
            Some(Action::ScrollPageDown)
        );
    }

    /// The web server status screen's log scrolls through the user's own
    /// scroll bindings, and the `?` help lists them under its own section.
    #[test]
    fn the_server_screen_scrolls_through_the_bindings_and_its_help_says_so() {
        let bindings = default_bindings();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            bindings.lookup(&key(KeyCode::PageUp), BindingScope::ServerScreen),
            Some(Action::ScrollPageUp)
        );
        assert_eq!(
            bindings.lookup(&key(KeyCode::PageDown), BindingScope::ServerScreen),
            Some(Action::ScrollPageDown)
        );
        assert_eq!(
            bindings.lookup(&key(KeyCode::Home), BindingScope::ServerScreen),
            Some(Action::ScrollToTop)
        );
        assert_eq!(
            bindings.lookup(&key(KeyCode::Up), BindingScope::ServerScreen),
            Some(Action::ScrollLineUp)
        );
        assert_eq!(
            bindings.lookup(&key(KeyCode::Down), BindingScope::ServerScreen),
            Some(Action::ScrollLineDown)
        );
        assert_eq!(
            bindings.lookup(&key(KeyCode::End), BindingScope::ServerScreen),
            Some(Action::ScrollToBottom)
        );
        let sections = bindings.help_sections();
        let (_, entries) = sections
            .iter()
            .find(|(name, _)| *name == SERVER_SCREEN_HELP_SECTION)
            .expect("the help lists the server screen");
        let labels: Vec<&str> = entries.iter().map(|(l, _)| l.as_str()).collect();
        assert!(labels.contains(&"PageUp/PageDown"), "{labels:?}");
        assert!(labels.contains(&"Home"), "{labels:?}");
        assert!(labels.contains(&"Up/Down"), "{labels:?}");
        // `q` is the screen's own return key, so End is the one that reaches.
        assert!(labels.contains(&"End"), "{labels:?}");
    }

    #[test]
    fn a_rebound_scroll_key_moves_the_server_screen_and_its_help() {
        let mut keys = crate::config::KeysConfig::default();
        keys.bindings
            .insert("scroll_page_up".to_string(), vec!["ctrl-u".to_string()]);
        let bindings = RuntimeBindings::from_keys_config(&keys);
        assert_eq!(
            bindings.lookup(
                &KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                BindingScope::ServerScreen
            ),
            Some(Action::ScrollPageUp)
        );
        let sections = bindings.help_sections();
        let (_, entries) = sections
            .iter()
            .find(|(name, _)| *name == SERVER_SCREEN_HELP_SECTION)
            .unwrap();
        assert!(
            entries.iter().any(|(l, _)| l == "Ctrl-u/PageDown"),
            "{entries:?}"
        );
    }

    #[test]
    fn help_scope_rejects_unrelated_actions() {
        let bindings = default_bindings();
        // 'n' is NewAgent in Left scope, should not resolve in Help
        let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(bindings.lookup(&n, BindingScope::Help), None);
    }

    // ── key_combination_to_bytes tests ─────────────────────────────────

    #[test]
    fn bytes_ctrl_letter() {
        let kc = key!(ctrl - g);
        assert_eq!(key_combination_to_bytes(&kc), Some(vec![0x07]));
        let kc_a = key!(ctrl - a);
        assert_eq!(key_combination_to_bytes(&kc_a), Some(vec![0x01]));
    }

    #[test]
    fn bytes_plain_char() {
        let kc = key!(space);
        assert_eq!(key_combination_to_bytes(&kc), Some(vec![0x20]));
    }

    #[test]
    fn bytes_page_up_down() {
        let kc_up = key!(pageup);
        assert_eq!(
            key_combination_to_bytes(&kc_up),
            Some(vec![0x1b, b'[', b'5', b'~'])
        );
        let kc_down = key!(pagedown);
        assert_eq!(
            key_combination_to_bytes(&kc_down),
            Some(vec![0x1b, b'[', b'6', b'~'])
        );
    }

    #[test]
    fn bytes_arrow_keys() {
        assert_eq!(
            key_combination_to_bytes(&key!(up)),
            Some(vec![0x1b, b'[', b'A'])
        );
        assert_eq!(
            key_combination_to_bytes(&key!(down)),
            Some(vec![0x1b, b'[', b'B'])
        );
    }

    #[test]
    fn bytes_enter_backspace() {
        assert_eq!(key_combination_to_bytes(&key!(enter)), Some(vec![0x0d]));
        assert_eq!(key_combination_to_bytes(&key!(backspace)), Some(vec![0x7f]));
    }

    #[test]
    fn interactive_byte_patterns_matches_defaults() {
        let bindings = default_bindings();
        let patterns = bindings.interactive_byte_patterns();
        // ToggleFullscreen default is Ctrl-g → 0x07.
        let result = patterns.match_sequence(&[0x07]);
        assert!(result.is_some());
        assert_eq!(result.unwrap().0, Action::ToggleFullscreen);
        assert!(!result.unwrap().1); // not conditional
    }

    #[test]
    fn interactive_byte_patterns_scroll_line_is_conditional() {
        let bindings = default_bindings();
        let patterns = bindings.interactive_byte_patterns();
        // ScrollLineUp default is Up → ESC [ A
        let result = patterns.match_sequence(&[0x1b, b'[', b'A']);
        assert!(result.is_some());
        assert_eq!(result.unwrap().0, Action::ScrollLineUp);
        assert!(result.unwrap().1); // conditional
    }

    #[test]
    fn interactive_byte_patterns_no_match() {
        let bindings = default_bindings();
        let patterns = bindings.interactive_byte_patterns();
        // Random byte sequence should not match
        assert!(patterns.match_sequence(&[0x01]).is_none());
    }

    #[test]
    fn empty_keys_config_resolves_all_default_bindings() {
        // KeysConfig::default() carries no bindings;
        // RuntimeBindings must still resolve defaults from BINDING_DEFS so runtime
        // keybindings are unchanged.
        let rb = RuntimeBindings::from_keys_config(&dux_core::config::KeysConfig::default());
        assert_ne!(rb.label_for(Action::OpenPalette), "");
        assert_ne!(rb.label_for(Action::Quit), "");
    }
}
