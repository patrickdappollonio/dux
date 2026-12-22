//! The welcome-screen tips every surface renders: the TUI's idle agent pane and
//! the web UI's center-pane welcome screen. A backticked word is drawn in an
//! accent colour on both surfaces; the backticks themselves are never shown.

use crate::action::Action;

/// Resolves an [`Action`] to its current keybinding label, through the TUI's
/// `RuntimeBindings`; core stays keybinding-agnostic.
pub(crate) type KeyLabelResolver<'a> = &'a dyn Fn(Action) -> String;

/// What a TUI tip may ask the terminal UI while it renders: the live key labels
/// and the glyphs it is drawing right now, so a tip naming an icon names the one
/// on screen. Core stays glyph- and keybinding-agnostic.
pub struct TuiTipContext<'a> {
    resolve: KeyLabelResolver<'a>,
    /// The mark the terminal UI's sidebar draws on a standalone row.
    pub(crate) standalone_glyph: &'a str,
}

impl std::fmt::Debug for TuiTipContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TuiTipContext")
            .field("standalone_glyph", &self.standalone_glyph)
            .finish_non_exhaustive()
    }
}

impl<'a> TuiTipContext<'a> {
    /// A context resolving key labels through `resolve`, drawing the standalone star as
    /// `standalone_glyph`.
    pub fn new(resolve: KeyLabelResolver<'a>, standalone_glyph: &'a str) -> Self {
        Self {
            resolve,
            standalone_glyph,
        }
    }

    /// The current keybinding label for `action`.
    pub fn key(&self, action: Action) -> String {
        (self.resolve)(action)
    }
}

/// One welcome tip, in the web's and the terminal UI's words.
#[derive(Debug)]
pub struct WelcomeTip {
    /// Web rendering, which names no keys: the web has no command palette and no
    /// keyboard shortcut for its menu. `None` = TUI-only tip.
    pub web: Option<&'static str>,
    /// TUI rendering, given the live key labels and glyphs. `None` = web-only tip.
    pub tui: Option<fn(&TuiTipContext<'_>) -> crate::prose::Prose>,
}

/// Every welcome tip.
pub const WELCOME_TIPS: &[WelcomeTip] = &[
    WelcomeTip {
        web: Some(
            "Lost? The `cog` up top opens the app menu. Preferences, config, macros, the lot, no keyboard archaeology required.",
        ),
        tui: Some(|cx| {
            format!(
                "Lost? `{}` opens the command palette. Every action lives there, even the ones you forgot existed.",
                cx.key(Action::OpenPalette)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Need more room? `Theater mode` hands the whole screen to the terminal, and a floating pill keeps the way back. Focus mode: activated.",
        ),
        tui: Some(|cx| {
            format!(
                "Need more room? `{}` toggles the agent pane fullscreen. Focus mode: activated.",
                cx.key(Action::ToggleFullscreen)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Hit `New agent`, search any project, and go: dux brings the project's own provider, and you can swap it later. The more, the merrier.",
        ),
        tui: Some(|cx| {
            format!(
                "A fresh agent with its own worktree is one `{}` away. The more, the merrier.",
                cx.key(Action::NewAgent)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Any CLI tool can be a provider. Just set its `command` in config.toml. No plugins, no adapters.",
        ),
        tui: Some(|_cx| {
            "Any CLI tool can be a provider. Just set its `command` in config.toml. No plugins, no adapters.".into()
        }),
    },
    WelcomeTip {
        web: Some("Each agent gets companion terminals. The `⋯` menu spawns as many as you like."),
        tui: Some(|cx| {
            format!(
                "Need a shell beside your agent? `{}` opens its companion terminal in the agent's directory.",
                cx.key(Action::ShowTerminal)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some("Hover a changed file and hit `Stage`. Git add, minus the typing."),
        tui: Some(|cx| {
            format!(
                "The selected file stages or unstages with `{}`. Git add, minus the typing.",
                cx.key(Action::StageUnstage)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "An agent's `⋯` menu carries `Fork agent…`, which clones the whole session into a brand new one. Cloning never felt so good.",
        ),
        tui: Some(|cx| {
            format!(
                "Forking the current agent into a brand new session is one `{}` away. Cloning never felt so good.",
                cx.key(Action::ForkAgent)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "Panes hop with `{}` and `{}`. Tab your way through everything.",
                cx.key(Action::FocusNext),
                cx.key(Action::FocusPrev)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "`Change agent provider…` in an agent's `⋯` menu swaps the CLI on that worktree. Been here before? dux resumes that provider's last session automatically.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text(format!("Open the palette with `{}` and run ", cx.key(Action::OpenPalette)))
                .name("change-agent-provider")
                .text(" to swap a worktree's CLI. Been here before? dux resumes that provider's last session automatically.")
        }),
    },
    WelcomeTip {
        web: Some(
            "dux remembers which providers you've run on each worktree. Swap away and back, and each one picks up right where you left it.",
        ),
        tui: Some(|_cx| {
            "dux remembers which providers you've run on each worktree. Swap away and back, and each one picks up right where you left it.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "In the `New agent` picker, each project's `⋯` menu can pin its own default provider. One project, one brain.",
        ),
        tui: Some(|_cx| {
            crate::prose::Prose::new()
                .text("Need to change which CLI new agents use? ")
                .name("change-default-provider")
                .text(" updates the global fallback. ")
                .name("change-project-default-provider")
                .text(" overrides just one project.")
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|_cx| {
            "Swapped providers while an agent was still running? dux queues the swap for its next launch and says so on the status line. You run the show.".into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|_cx| {
            "The mouse works everywhere: click panes, scroll output, select files. Go ahead, click around.".into()
        }),
    },
    WelcomeTip {
        web: Some("Drag the sidebar's right edge to resize it. It remembers."),
        tui: Some(|_cx| {
            "Drag pane borders with the mouse to resize them. No keybindings required.".into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "Each agent gets its own companion terminal. Press `{}` to open it, and again to drop back into it.",
                cx.key(Action::ShowTerminal)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Don't need the Changes pane? `Hide Changes pane` in its `⋯` menu tucks it away, and a button in the header brings it back.",
        ),
        tui: Some(|cx| {
            format!(
                "Don't need the Changes pane? `{}` hides it. Want it gone for good? Check the command palette.",
                cx.key(Action::ToggleGitPane)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "The left sidebar folds away with `{}`. Maximum screen real estate, minimum distractions.",
                cx.key(Action::ToggleSidebar)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|_cx| {
            "Every keybinding is configurable. Open config.toml and make dux truly yours.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Worktrees are the secret sauce: an agent in a project gets its own isolated branch. No conflicts, ever.",
        ),
        tui: Some(|_cx| {
            "Worktrees are the secret sauce: an agent in a project gets its own isolated branch. No conflicts, ever.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Spot a ✷ in the sidebar? Standalone. That agent or terminal lives in your own folder, not a worktree dux made. Your folder, your rules.",
        ),
        // The TUI draws its own star, a Nerd Font glyph when
        // `[ui] nerd_font_icons` is on.
        tui: Some(|cx| {
            format!(
                "Spot a {} in the sidebar? Standalone. That agent or terminal lives in your own folder, not a worktree dux made. Your folder, your rules.",
                cx.standalone_glyph
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "`Add project…` in the launcher's `▾` menu browses the server's own disk, so you can adopt a repo from a phone on the sofa.",
        ),
        tui: Some(|cx| {
            format!(
                "The project browser opens with `{}`. Add worktrees from anywhere on disk.",
                cx.key(Action::OpenProjectBrowser)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "The help overlay, the full keybinding reference, opens with `{}`, right in the app.",
                cx.key(Action::ToggleHelp)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Macros let you save and replay prompts. The slash button on the floating pill drops one into the terminal without sending it, so you still get the last word.",
        ),
        tui: Some(|cx| {
            format!(
                "Macros let you save and replay prompts. Configure them in config.toml, trigger with `{}`.",
                cx.key(Action::OpenMacroBar)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Launch 5 agents on 5 worktrees and let them all work in parallel. Conflicts? Let AI sort it out.",
        ),
        tui: Some(|_cx| {
            "Launch 5 agents on 5 worktrees and let them all work in parallel. Conflicts? Let AI sort it out.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Tired of typing the same prompt to your AI agent over and over? Turn it into a macro. `Edit macros…` sits in the cog menu, under `Configuration`.",
        ),
        tui: Some(|_cx| {
            "Tired of typing the same prompt to your AI agent over and over? Turn it into a macro!"
                .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Dux runs Claude the way Anthropic intended. No workarounds, no bans. Just vibes.",
        ),
        tui: Some(|_cx| {
            "Dux runs Claude the way Anthropic intended. No workarounds, no bans. Just vibes."
                .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "The config file is also the documentation, and `Edit config file…` in the cog menu's `Configuration` group opens it right here. Every option is configurable and the comments explain it all.",
        ),
        tui: Some(|_cx| {
            "The config file is also the documentation. Every option is configurable and the comments explain it all.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Curious what you changed in your config? `dux config diff` in a shell on the server spells out exactly what's different from the defaults, and it's safe to paste into a bug report.",
        ),
        tui: Some(|_cx| {
            "Curious what you changed in your config? Run `dux config diff` to see exactly what's different from the defaults.".into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "Agent keybinds clashing with dux? `{}` goes fullscreen, where keys go straight to the agent.",
                cx.key(Action::ToggleFullscreen)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Leave the branch name blank in `New agent…` and dux names your next chaos gremlin for you.",
        ),
        tui: Some(|_cx| {
            "New agent prompt looking too empty? Tick the pet-name checkbox and let dux name your next chaos gremlin.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Install the `gh` CLI and your agents can create commits and open pull requests themselves. dux spots the PR and hangs a banner over the terminal.",
        ),
        tui: Some(|_cx| {
            "Install the `gh` CLI and your agents can create commits and pull requests. Pair it with macros or skills to match your style.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Your MCP servers, tools, and hooks? They all just work. We don't mess with your setup. Promise.",
        ),
        tui: Some(|_cx| {
            "Your MCP servers, tools, and hooks? They all just work. We don't mess with your setup. Promise.".into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "Terminal looking glitchy? `{}` redraws the entire screen. Good as new.",
                cx.key(Action::ForceRedraw)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: None,
        tui: Some(|cx| {
            format!(
                "The command palette (`{}`) has features that don't have keybinds. Poke around, you might be surprised.",
                cx.key(Action::OpenPalette)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "One agent can run several provider sessions at once on the very same worktree. The `+` on the tab strip adds one, and its dropdown picks a different CLI.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text("One agent, several provider sessions, one worktree. ")
                .name("new-agent-tab")
                .text(format!(
                    " in the palette adds a tab and `{}` walks the strip.",
                    cx.key(Action::NextTab)
                ))
        }),
    },
    WelcomeTip {
        web: Some(
            "In theater mode the floating pill is yours to drag, so park the way out wherever your thumb already lives.",
        ),
        tui: Some(|cx| {
            format!(
                "Fullscreen (`{}`) doesn't draw the tab strip at all, so hop tabs before you dive in.",
                cx.key(Action::ToggleFullscreen)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Only one device types at a time. When somebody else is driving, a card names them and `Take over` hands you the keyboard, with nothing lost.",
        ),
        tui: Some(|cx| {
            format!(
                "The terminal UI is just another device in the queue: when a browser is driving, a card says so and `{}` presses its `Take over` button on the focused pane.",
                cx.key(Action::FocusAgent)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Who needs a repository? `New standalone agent…` in the launcher's `▾` menu drops an agent right into a folder to edit the files in place: no branch, no copy, no git. Name it and dux makes a fresh folder, or hand it one you already have, which dux never moves or removes.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text("Who needs a repository? ")
                .name("new-standalone-agent")
                .text(format!(
                    " in the palette (`{}`) drops an agent right into a folder to edit the files in place: no branch, no copy, no git. Name it and dux makes a fresh folder, or hand it one you already have, which dux never moves or removes.",
                    cx.key(Action::OpenPalette)
                ))
        }),
    },
    WelcomeTip {
        web: Some(
            "Need a plain shell before you've added a single project? `New standalone terminal` in the launcher's `▾` menu opens one in your home directory, owned by nothing at all.",
        ),
        tui: Some(|_cx| {
            crate::prose::Prose::new()
                .text("Need a plain shell before you've added a single project? ")
                .name("new-standalone-terminal")
                .text(" in the palette opens one in your home directory, owned by nothing at all.")
        }),
    },
    WelcomeTip {
        web: Some(
            "The Changes pane totals the green and red lines for every group and for the pane itself, and a big sum reads in thousands, rounded down so it never oversells.",
        ),
        tui: Some(|_cx| {
            "The changes pane totals the green and red lines for every group and for the pane itself, and a big sum reads in thousands, rounded down so it never oversells.".into()
        }),
    },
    WelcomeTip {
        web: Some(
            "An agent tied to a pull request wears a one-line banner with the PR's number, state and title, color-coded, and clicking it opens the PR in a new tab.",
        ),
        tui: Some(|cx| {
            format!(
                "An agent tied to a pull request wears a one-line banner with the PR's number, state and title, and `{}` opens it in your browser.",
                cx.key(Action::OpenCurrentPullRequest)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Stage what you want, then `Commit…`, `Push` and `Pull` in the Changes pane's `⋯` menu do the everyday git chores. No shell required.",
        ),
        tui: Some(|cx| {
            format!(
                "Stage what you want, `{}` writes the commit and `{}` pushes it. No shell required.",
                cx.key(Action::CommitChanges),
                cx.key(Action::PushToRemote)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Upgraded and wondering what landed? The cog menu keeps `What's new…` and `Welcome screen…` around long after you dismissed them.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text("Upgraded and wondering what landed? ")
                .name("show-release-notes")
                .text(format!(
                    " in the palette (`{}`) reopens the notes, and ",
                    cx.key(Action::OpenPalette)
                ))
                .name("show-welcome-screen")
                .text(" brings the duck back.")
        }),
    },
    WelcomeTip {
        web: Some(
            "Click a changed file to read its diff, syntax highlighting included, no checkout required.",
        ),
        tui: Some(|cx| {
            format!(
                "The selected file's diff opens with `{}`, syntax highlighting included, no checkout required.",
                cx.key(Action::OpenDiff)
            )
            .into()
        }),
    },
    WelcomeTip {
        web: Some(
            "Agents keep running when you close this tab. Come back any time; the terminal repaints like you never left.",
        ),
        tui: None,
    },
    WelcomeTip {
        web: Some(
            "Hover an agent's status icon to see how it's doing: green runs, amber waits, gray is gone.",
        ),
        tui: None,
    },
    // Web-only on purpose: the TUI's answer is to open the worktree in your editor.
    WelcomeTip {
        web: Some(
            "Faster to fix the typo than to explain it? `Open editor` in the Changes pane header opens a real editor over the worktree, file tree and all.",
        ),
        tui: None,
    },
    // Web-only on purpose: in the TUI a dropped file is your terminal's business.
    WelcomeTip {
        web: Some(
            "Drag a screenshot onto the terminal and dux saves it on the server and pastes its path into the prompt, ready for you to finish the sentence.",
        ),
        tui: None,
    },
    // Web-only on purpose: there is no soft keyboard in front of the TUI.
    WelcomeTip {
        web: Some(
            "On a phone the message box under the terminal is where autocorrect, swipe typing and voice input actually work. `Send` delivers the lot and presses Enter for you.",
        ),
        tui: None,
    },
    // Mechanism-light: the next tip teaches the how, and naming `dux server` here
    // would be a half-truth, since a second process meets the config lock.
    WelcomeTip {
        web: Some(
            "That agent grinding away in your terminal? It's this one. Same worktree, same branch, one engine wearing two faces.",
        ),
        tui: Some(|_cx| {
            "Your agents don't live in this window, they live in worktrees. Serve dux over the web and the very same sessions turn up on your phone, mid-thought. No protocol layer, no adapter.".into()
        }),
    },
    // `start-web-server` is a palette-only command, so naming it literally is
    // correct: there is no keybinding label to resolve.
    WelcomeTip {
        web: Some(
            "This whole web UI can be born from the terminal UI: the `start-web-server` command flips dux inside out, and the agents never notice.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text("dux has a second face: ")
                .name("start-web-server")
                .text(format!(
                    " in the palette (`{}`) serves this whole thing to your browser. Your agents keep purring through the swap.",
                    cx.key(Action::OpenPalette)
                ))
        }),
    },
    // `start-background-server` is palette-only too, so naming it literally is
    // correct; the palette's own key comes from the resolver.
    WelcomeTip {
        web: Some(
            "Someone may be sitting in the terminal UI this very second: `serve_while_tui` runs both faces at once. First one to type drives, everybody else gets front-row seats.",
        ),
        tui: Some(|cx| {
            crate::prose::Prose::new()
                .text("Not ready to hand your terminal over? ")
                .name("start-background-server")
                .text(format!(
                    " in the palette (`{}`) serves the web UI behind your back instead. The top bar starts counting who wandered in.",
                    cx.key(Action::OpenPalette)
                ))
        }),
    },
];

/// The web-surface tip strings, in declaration order.
pub(crate) fn web_tips() -> Vec<String> {
    WELCOME_TIPS
        .iter()
        .filter_map(|t| t.web.map(str::to_string))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered_tui_tips() -> Vec<String> {
        let resolve = |a: Action| format!("{a:?}");
        let cx = TuiTipContext::new(&resolve, "\u{2737}");
        WELCOME_TIPS
            .iter()
            .filter_map(|t| t.tui.map(|f| f(&cx).plain()))
            .collect()
    }

    #[test]
    fn every_tip_has_at_least_one_variant() {
        for (i, tip) in WELCOME_TIPS.iter().enumerate() {
            assert!(
                tip.web.is_some() || tip.tui.is_some(),
                "tip {i} has no rendering for any surface"
            );
        }
    }

    #[test]
    fn every_present_variant_has_balanced_backticks() {
        let resolve = |a: Action| format!("{a:?}");
        let cx = TuiTipContext::new(&resolve, "\u{2737}");
        for (i, tip) in WELCOME_TIPS.iter().enumerate() {
            if let Some(web) = tip.web {
                assert_eq!(
                    web.matches('`').count() % 2,
                    0,
                    "web variant of tip {i} has unbalanced backticks: {web}"
                );
            }
            if let Some(tui) = tip.tui {
                let rendered = tui(&cx).plain();
                assert_eq!(
                    rendered.matches('`').count() % 2,
                    0,
                    "tui variant of tip {i} has unbalanced backticks: {rendered}"
                );
            }
        }
    }

    /// The standalone tip names the star the terminal UI is drawing, so a
    /// Nerd Font user reads the Nerd star, while the web keeps the plain one.
    #[test]
    fn the_tui_standalone_tip_names_the_star_on_screen() {
        let resolve = |a: Action| format!("{a:?}");
        let nerd_star = "\u{F005}";
        let cx = TuiTipContext::new(&resolve, nerd_star);
        let rendered: Vec<String> = WELCOME_TIPS
            .iter()
            .filter_map(|t| t.tui.map(|f| f(&cx).plain()))
            .filter(|tip| tip.contains("Standalone."))
            .collect();
        assert_eq!(rendered.len(), 1, "{rendered:?}");
        assert!(rendered[0].starts_with(&format!("Spot a {nerd_star} ")));
        assert!(!rendered[0].contains('\u{2737}'));
        assert!(
            web_tips()
                .iter()
                .any(|tip| tip.starts_with("Spot a \u{2737} in the sidebar?")),
            "the web tip keeps the plain star"
        );
    }

    #[test]
    fn web_tips_is_non_empty() {
        assert_ne!(web_tips(), Vec::<String>::new());
    }

    /// The web's plain-shell tip names the launcher entry the browser really
    /// draws: the launcher's row title, with no "in your home folder" tail it
    /// never shows.
    #[test]
    fn the_web_plain_shell_tip_names_the_launchers_standalone_terminal() {
        let tip = web_tips()
            .into_iter()
            .find(|tip| tip.starts_with("Need a plain shell"))
            .expect("the plain-shell tip");
        assert!(
            tip.contains("`New standalone terminal`"),
            "the tip names the launcher's row title exactly: {tip}"
        );
        assert!(
            !tip.contains("`New standalone terminal in your home folder`"),
            "the launcher draws no such row title: {tip}"
        );
        assert!(
            !tip.contains("Terminals"),
            "the web draws no `Terminals` divider before the first project: {tip}"
        );
    }

    /// House style: a tip leads with the feature it is selling and keeps the
    /// key reference secondary, so the opening words are never the key itself.
    #[test]
    fn no_tip_leads_with_a_key_label() {
        for (i, tip) in rendered_tui_tips().iter().enumerate() {
            let lead = tip.split('`').next().unwrap_or_default().trim();
            assert!(
                !lead.is_empty() && !lead.eq_ignore_ascii_case("the"),
                "tip {i} opens on a key label instead of its feature: {tip}"
            );
        }
    }

    /// House style: em-dashes read as machine-written prose, so tip text uses
    /// commas or full stops instead. Applies to both surfaces.
    #[test]
    fn no_tip_text_contains_an_em_dash() {
        for (i, web) in web_tips().iter().enumerate() {
            assert!(!web.contains('—'), "web tip {i} contains an em-dash: {web}");
        }
        for (i, tui) in rendered_tui_tips().iter().enumerate() {
            assert!(!tui.contains('—'), "tui tip {i} contains an em-dash: {tui}");
        }
    }

    /// The web has no command palette and no keyboard shortcut for its cog
    /// menu, so a web tip that names a key or a palette is pointing at a
    /// surface the reader is not on. Name the affordance instead: the cog app
    /// menu, a `⋯` menu, a button, the Preferences dialog.
    #[test]
    fn web_tips_never_name_a_key_or_a_palette() {
        for (i, web) in web_tips().iter().enumerate() {
            for banned in ["Ctrl-", "Ctrl+", "palette", "keybind"] {
                assert!(
                    !web.contains(banned),
                    "web tip {i} mentions {banned:?}, which does not exist on the web: {web}"
                );
            }
        }
    }

    /// A palette command a tip names is a name the terminal UI draws as a chip,
    /// never a word between backticks, and every name a tip carries is a real
    /// palette command.
    #[test]
    fn a_tip_names_palette_commands_as_names_and_never_between_backticks() {
        let resolve = |a: Action| format!("{a:?}");
        let cx = TuiTipContext::new(&resolve, "\u{2737}");
        let mut named = 0;
        for tip in WELCOME_TIPS.iter().filter_map(|t| t.tui) {
            let prose = tip(&cx);
            for segment in prose.segments() {
                match segment {
                    crate::prose::ProseSegment::Name { name, .. } => {
                        named += 1;
                        assert!(
                            crate::palette::PALETTE_COMMANDS
                                .iter()
                                .any(|command| command.name == name),
                            "{name} is not a palette command: {}",
                            prose.plain()
                        );
                    }
                    crate::prose::ProseSegment::Text(text) => {
                        for (at, span) in text.split('`').enumerate() {
                            assert!(
                                at % 2 == 0
                                    || !crate::palette::PALETTE_COMMANDS
                                        .iter()
                                        .any(|command| command.name == span),
                                "{span} is a palette command written between backticks: {}",
                                prose.plain()
                            );
                        }
                    }
                }
            }
        }
        assert!(named >= 9, "the tips name {named} palette commands");
    }

    /// A floor, NOT a target: these counts exist so a refactor cannot quietly
    /// strip the web renderings back off the shared tips. Adding tips is
    /// welcome; dropping below the floor is the bug.
    #[test]
    fn the_surfaces_keep_the_tips_they_have() {
        let web = web_tips().len();
        let shared = WELCOME_TIPS
            .iter()
            .filter(|t| t.web.is_some() && t.tui.is_some())
            .count();
        assert!(web >= 30, "web tips fell to {web}");
        assert!(shared >= 30, "shared tips fell to {shared}");
    }
}
