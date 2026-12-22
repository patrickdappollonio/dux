//! The command-palette registry: every command the TUI's command palette can
//! run, with the action it dispatches and its dashed name and description.
//! Keybindings stay TUI-side; the web's independent app menu does not read it.

pub mod search;

use crate::action::Action;

/// One row of the palette registry.
#[derive(Debug)]
pub struct PaletteCommand {
    /// The action this command dispatches (the join key to TUI keybindings).
    pub action: Action,
    /// The dashed command name shown and matched in the palette (e.g.
    /// `start-web-server`). This is the stable command id.
    pub name: &'static str,
    /// One-line description shown alongside the name in the palette.
    pub description: &'static str,
}

/// The palette registry, in `keybindings::BINDING_DEFS` order so the palette
/// listing is stable. Every entry joins 1:1 to a binding by [`Action`].
pub const PALETTE_COMMANDS: &[PaletteCommand] = &[
    // ── Projects pane ─────────────────────────────────────────────
    PaletteCommand {
        action: Action::ToggleProject,
        name: "toggle-project",
        description: "Collapse or expand the selected project's agents",
        // TUI-only: the web's flat agent list has no project grouping to
        // collapse; its collapsible sections are Terminals and the quiet tail.
    },
    PaletteCommand {
        action: Action::NewAgent,
        name: "new-agent",
        description: "Create a new agent for the selected project",
        // Per-project: web's new-agent dialog is launched per project row/menu.
    },
    PaletteCommand {
        action: Action::NewAgentFromPr,
        name: "new-agent-from-pr",
        description: "Create a new agent from a GitHub pull request",
        // Per-project: web exposes "New agent from PR in <project>" per project.
    },
    PaletteCommand {
        action: Action::NewAgentFromWorktree,
        name: "new-agent-from-worktree",
        description: "Create a new agent from an existing git worktree",
        // Per-project: web's attach-worktree dialog is launched per project.
    },
    PaletteCommand {
        action: Action::ManageProjects,
        name: "manage-projects",
        description: "Manage a project: its actions, settings and base branch",
        // Global (chooser): lists every project and opens the pick's action
        // list, the same `⋯` menu the web's "Projects…" list holds per row.
    },
    PaletteCommand {
        action: Action::ManageWorktrees,
        name: "manage-worktrees",
        description: "Remove a worktree dux manages for a project, and optionally its branch",
        // Per-project: the web has this as the project row's Worktrees dialog,
        // the manual override for deleting a branch; no app-menu entry.
    },
    PaletteCommand {
        action: Action::FilterAgents,
        name: "filter-agents",
        description: "Filter the agent list by name, branch, project, or folder",
        // GLOBAL (display-only): a live filter over the flat agent list, mirroring
        // the web sidebar/hub search box. It never mutates or persists sessions.
    },
    PaletteCommand {
        action: Action::ForkAgent,
        name: "fork-agent",
        description: "Fork the selected agent into a fresh worktree and session",
        // Per-session: web exposes "Fork agent…" from the session context.
    },
    PaletteCommand {
        action: Action::ChangeAgentProvider,
        name: "change-agent-provider",
        description: "Swap this worktree's provider",
        // Per-session: web exposes the provider picker from the session menu.
    },
    PaletteCommand {
        action: Action::NewTab,
        name: "new-agent-tab",
        description: "Add a tab to the selected agent, choosing its provider",
        // Per-session: web adds tabs from the tab strip's + button.
    },
    PaletteCommand {
        action: Action::CloseTab,
        name: "close-tab",
        description: "Close the focused tab of the selected agent",
    },
    PaletteCommand {
        action: Action::StopTab,
        name: "stop-agent-tab",
        description: "Stop the focused tab of the selected agent, keeping the tab",
        // Per-tab: the web has it as "Stop tab…" in each running tab's menu.
    },
    PaletteCommand {
        action: Action::StartNewConversation,
        name: "start-new-conversation",
        description: "Replace the stopped conversation in focus with a new one",
        // Per-tab: the web has it on the stopped tab's card and as "Start a new
        // conversation" in that tab's menu; the command line does not.
    },
    PaletteCommand {
        action: Action::MakeTabFirst,
        name: "make-first-tab",
        description: "Make the focused tab the selected agent's first tab, the one that starts and resumes it",
        // Per-tab: the web has it as "Make first tab" in each non-first tab's
        // menu, and the command line as `dux agents tabs make-first`.
    },
    PaletteCommand {
        action: Action::MoveTabLeft,
        name: "move-tab-left",
        description: "Move the focused tab of the selected agent, or its docked terminal, one place left",
        // Per-tab: the web reorders tabs by dragging a pill along the strip, so
        // it gets no app-menu entry for this.
    },
    PaletteCommand {
        action: Action::MoveTabRight,
        name: "move-tab-right",
        description: "Move the focused tab of the selected agent, or its docked terminal, one place right",
        // Per-tab: see move-tab-left.
    },
    PaletteCommand {
        action: Action::ChangeDefaultProvider,
        name: "change-default-provider",
        description: "Change the global default provider for new agents in projects without a project-specific override",
        // GLOBAL: the web has it as the `defaults.provider` preference row,
        // written through the same config PATCH.
    },
    PaletteCommand {
        action: Action::ChangeProjectDefaultProvider,
        name: "change-project-default-provider",
        description: "Change the selected project's default provider for future agents in that project only",
        // Per-project: web edits this in the project settings dialog.
    },
    PaletteCommand {
        action: Action::ChangeTheme,
        name: "change-theme",
        description: "Switch the dux color theme",
        // TUI-only: the web is pinned DARK and has no theme switcher. `main.tsx`
        // force-adds the `.dark` class and the light tokens are inert.
    },
    PaletteCommand {
        action: Action::ReloadConfig,
        name: "reload-config",
        description: "Reload config.toml after validating it",
        // GLOBAL: reloads the whole config; it acts on no selected target.
        // Web equivalent: the app menu's Configuration submenu.
    },
    PaletteCommand {
        action: Action::StartWebServer,
        name: "start-web-server",
        description: "Stop the TUI and serve the dux web UI over your running agents",
        // TUI-only: this IS the escape hatch INTO the web UI; meaningless once
        // you are already in the web UI.
    },
    PaletteCommand {
        action: Action::StartBackgroundServer,
        name: "start-background-server",
        description: "Serve the dux web UI in the background and keep using the TUI",
        // TUI-only, and for the same reason as start-web-server: it is a way
        // into the web UI, named distinctly because the two act differently.
    },
    PaletteCommand {
        action: Action::StopBackgroundServer,
        name: "stop-background-server",
        description: "Stop serving the web UI in the background; your agents keep running",
        // TUI-only: the web has no way to stop the server it runs in; closing
        // the browser tab is its equivalent.
    },
    PaletteCommand {
        action: Action::ViewServerLog,
        name: "view-server-log",
        description: "Open the server's log full-screen while dux serves in the background",
        // TUI-only: `dux server` prints this log to its terminal and the flip shows
        // it on its status screen; the web has no view of it.
    },
    PaletteCommand {
        action: Action::SetTailscaleMode,
        name: "set-tailscale-mode",
        description: "Choose whether dux binds your Tailscale address, and apply it now",
        // GLOBAL: the web has it as the Preferences dialog's Tailscale row, not
        // an app-menu entry, because a preference is a row and never a menu item.
    },
    PaletteCommand {
        action: Action::ToggleProjectAutoReopenAgents,
        name: "toggle-project-auto-reopen-agents",
        description: "Opt the selected project in or out of startup agent reopening",
        // Per-project: web edits this in the project settings dialog.
    },
    PaletteCommand {
        action: Action::ToggleAgentAutoReopen,
        name: "toggle-agent-auto-reopen",
        description: "Opt the selected agent in or out of startup reopening",
        // Per-session: web toggles this from the session actions group.
    },
    PaletteCommand {
        action: Action::ConfigureStartupCommand,
        name: "configure-startup-command",
        description: "Configure the selected project's startup command",
        // Per-project: web edits this in the project settings dialog.
    },
    PaletteCommand {
        action: Action::ConfigureGlobalEnv,
        name: "configure-global-env",
        description: "Configure environment variables inherited by every project",
        // GLOBAL: the global env applies to every project; no target.
        // Web equivalent: the app menu's Configuration submenu.
    },
    PaletteCommand {
        action: Action::ConfigureProjectEnv,
        name: "configure-project-env",
        description: "Configure environment variables for the selected project's agents and terminals",
        // Per-project: web edits this in the project settings dialog.
    },
    PaletteCommand {
        action: Action::RerunStartupCommandOnAgent,
        name: "rerun-startup-command-on-agent",
        description: "Rerun the selected agent's startup command",
        // Per-session: the web has it as "Rerun startup command" in the agent's
        // ⋯ menu (`POST /api/v1/sessions/:id/rerun-startup-command`).
    },
    PaletteCommand {
        action: Action::ReadStartupCommandLogs,
        name: "read-startup-command-logs",
        description: "Read startup command logs for the selected agent or project",
        // Both scopes exist on the web as row-menu actions: the agent scope in
        // the agent row's menu, the project scope in the project row's menu.
    },
    PaletteCommand {
        action: Action::FocusAgent,
        name: "show-agent",
        description: "Show and focus the selected agent",
        // Per-session: the web selects an agent by clicking its sidebar or
        // mobile-hub row, there is no named session-switching group.
    },
    PaletteCommand {
        action: Action::OpenProjectBrowser,
        name: "add-project",
        description: "Open the project browser",
        // TUI-only: opens the project browser to add a NEW project. The web
        // UI surfaces this through a dedicated Add-project button.
    },
    PaletteCommand {
        action: Action::CloneProject,
        name: "clone-project",
        description: "Clone a repository and start an agent on it",
        // The web surfaces this as "Clone a repository…" in the Add project
        // submenu of the app menu and the launcher's `▾` menu, not as a command.
    },
    PaletteCommand {
        action: Action::CopyPath,
        name: "copy-path",
        description: "Copy the selected agent's directory",
        // Per-session: the web has it as "Copy local path" in the agent's ⋯
        // menu, copying the session's worktree path.
    },
    PaletteCommand {
        action: Action::OpenWorktreeInEditor,
        name: "open-worktree",
        description: "Open the selected agent's directory in the configured editor",
        // Near-equivalent, not the same command: the web's "Open editor" opens
        // the currently open file, not the worktree root, and only on local access.
    },
    PaletteCommand {
        action: Action::ChooseWorktreeEditor,
        name: "open-worktree-with",
        description: "Choose which editor should open the selected agent's directory",
        // Near-equivalent, same shape as `open-worktree`: the web's editor picker
        // targets the open file rather than the worktree root, and is local-only.
    },
    PaletteCommand {
        action: Action::RefreshProject,
        name: "pull-project",
        description: "Git pull the selected project checkout",
        // Per-project: web exposes "Pull <project>…" per project row.
    },
    PaletteCommand {
        action: Action::CheckoutProjectDefaultBranch,
        name: "checkout-project-default-branch",
        description: "Check out the selected project's default branch",
        // Per-project: web exposes "Checkout default branch for <project>…".
    },
    PaletteCommand {
        action: Action::ChangeProjectBaseBranch,
        name: "change-project-base-branch",
        description: "Switch the selected project to a branch you pick and branch new worktrees from it",
        // Per-project: the web's "Change base branch…" in the project `⋯` menu,
        // so it has no app-menu entry of its own.
    },
    PaletteCommand {
        action: Action::ReconnectAgent,
        name: "reconnect-agent",
        description: "Restart the CLI for the selected agent",
        // TUI-only: plain (resume) reconnect has no web surface; the web's
        // agent menu deliberately offers only the confirmed force variant.
    },
    PaletteCommand {
        action: Action::ShowTerminal,
        name: "show-terminal",
        description: "Open the first companion terminal, or launch a new one in the agent's directory",
        // Per-session: web manages companion terminals per session inline.
    },
    PaletteCommand {
        action: Action::CycleTerminalLayout,
        name: "cycle-terminal-layout",
        description: "Cycle the center pane between the agent, the split with its terminals, and the terminals",
        // Per-agent: the web's layout controls are the dock strip's buttons and
        // the floating layout control, so it gets no app-menu entry for this.
    },
    PaletteCommand {
        action: Action::DeleteSession,
        name: "delete-agent",
        description: "Delete the selected agent session",
        // Per-session: web deletes a session via its per-row delete + confirm.
    },
    PaletteCommand {
        action: Action::CloseTerminal,
        name: "close-terminal",
        description: "Close the selected terminal",
        // Per-terminal: the web closes a terminal from its row's or its dock
        // pill's menu, behind the same confirm.
    },
    PaletteCommand {
        action: Action::OpenCurrentPullRequest,
        name: "open-current-pr",
        description: "Open the pull request the band shows in the default browser",
        // Per-session: web links to the PR directly from the session's PR badge.
    },
    PaletteCommand {
        action: Action::PullRequests,
        name: "pull-requests",
        description: "Show, order, attach and hide the selected agent's pull requests",
        // Per-session: the web's counterpart is "Pull requests…" in the agent's
        // own ⋯ menu, so no app-menu entry is warranted.
    },
    // ── Global ────────────────────────────────────────────────────
    PaletteCommand {
        action: Action::ToggleSidebar,
        name: "toggle-sidebar",
        description: "Collapse or expand the projects sidebar",
        // GLOBAL: the web collapses its sidebar to an icon rail, desktop only,
        // via `SidebarTrigger` and a chord.
    },
    PaletteCommand {
        action: Action::ToggleGitPane,
        name: "toggle-git-pane",
        description: "Collapse or expand the Changes pane",
        // TUI-only: TUI-specific pane layout.
    },
    PaletteCommand {
        action: Action::ToggleHelp,
        name: "help",
        description: "Open the help overlay",
        // TUI-only: the help overlay enumerates TUI keybindings, which do not
        // apply to the web.
    },
    PaletteCommand {
        action: Action::ForceRedraw,
        name: "force-redraw",
        description: "Force a full terminal redraw (clears rendering artifacts)",
        // TUI-only: a terminal-redraw concept with no web analog.
    },
    // ── Palette-only (no direct keybinding) ────────────────────────
    PaletteCommand {
        action: Action::KillRunning,
        name: "kill-running",
        description: "Open a modal to kill running agents and companion terminals",
        // GLOBAL: the web's app menu opens Task Manager, which lists dux, every
        // agent tab and every terminal, with confirmed immediate stops.
    },
    PaletteCommand {
        action: Action::ClearStatusLine,
        name: "clear-status-line",
        description: "Clears the last message.",
        // TUI-only: the web shows statuses as toasts, each with its own close
        // button and swipe to dismiss.
    },
    PaletteCommand {
        action: Action::DetachAgent,
        name: "detach-agent",
        description: "Ask the selected agent to shut down and wait the configured \
                      shutdown timeout before forcing it; it stays listed as Detached \
                      and can be resumed",
        // Per-session: the web has "Detach agent…" in the agent's ⋯ menu, behind
        // the same confirmation and quoting the same configured wait.
    },
    PaletteCommand {
        action: Action::RecreateWorkingCopy,
        name: "recreate-working-copy",
        description: "Check the selected agent's branch out again at the path its \
                      working copy used to occupy, for an agent whose working copy is \
                      gone from disk",
        // Per-session and offered only when the working copy is gone: "Recreate
        // working copy…" in the agent's ⋯ menu, behind a confirmation.
    },
    PaletteCommand {
        action: Action::NewTerminal,
        name: "new-terminal-for-agent",
        description: "Spawn a new companion terminal in the selected agent's directory",
        // Per-session: web spawns agent terminals from the session row menu inline.
    },
    PaletteCommand {
        action: Action::NewProjectTerminal,
        name: "new-terminal-for-project",
        description: "Open a terminal at the repo root of a project you pick",
        // Per-project: web spawns project terminals from the project row menu inline.
    },
    PaletteCommand {
        action: Action::NewStandaloneAgent,
        name: "new-standalone-agent",
        description: "Start an agent right in a folder: a new one dux makes, or one you have",
        // Global and parameter-free: also a row in the web's creation menu,
        // beside new-standalone-terminal.
    },
    PaletteCommand {
        action: Action::NewStandaloneTerminal,
        name: "new-standalone-terminal",
        description: "Open a standalone terminal in your home directory",
        // Global and parameter-free: also a row in the web app menu.
    },
    PaletteCommand {
        action: Action::NewTerminalRowTab,
        name: "add-terminal-tab",
        description: "Add another shell to the selected project or standalone terminal, as its last tab",
        // Per-row: the web adds a tab with the `+` on the row's strip, and the
        // command line with `dux terminals add --row`, so no app-menu entry.
    },
    PaletteCommand {
        action: Action::CloseTerminalRow,
        name: "close-terminal-tabs",
        description: "Close every tab of the selected project or standalone terminal",
        // Per-row: the web closes a whole row from the row's own Close, and the
        // command line with `dux terminals rm --row`, so no app-menu entry.
    },
    PaletteCommand {
        action: Action::RenameSession,
        name: "rename-agent",
        description: "Rename the selected agent session",
        // Per-session: web exposes "Rename…" from the session actions group.
    },
    PaletteCommand {
        action: Action::OpenAgentInfo,
        name: "agent-info",
        description: "Show the selected agent's details and branch lineage",
        // Per-session: the web exposes "Agent info…" from the session ⋯ menu.
    },
    PaletteCommand {
        action: Action::ShowHeldBackVariables,
        name: "show-held-back-variables",
        description: "Show the variable names dux held back from the selected agent",
        // Per-session: the web exposes "Held-back variables…" from the agent menu,
        // and `dux agents show` prints the same names.
    },
    PaletteCommand {
        action: Action::ShowWelcomeScreen,
        name: "show-welcome-screen",
        description: "Show the dux welcome screen and getting-started steps",
        // GLOBAL and parameter-free, with no default keybinding: the web shows
        // the screen on a first load and reaches it from its app menu.
    },
    PaletteCommand {
        action: Action::ShowReleaseNotes,
        name: "show-release-notes",
        description: "Show what's new in the running dux version",
        // GLOBAL and parameter-free, with no default keybinding for the same
        // reason; the `[ui] disable_release_notes` flag suppresses its auto-show.
    },
    PaletteCommand {
        action: Action::DeleteProject,
        name: "delete-project",
        description: "Remove the selected project and its sessions",
        // Per-project: the web offers both in the project's ⋯ menu, separately
        // confirmed: "Remove project…" keeps files, "Delete project…" cascades.
    },
    PaletteCommand {
        action: Action::RemoveProject,
        name: "remove-project",
        description: "Remove project from app (keeps files on disk)",
        // Per-project: web removes a project from its per-project menu/dialog.
    },
    PaletteCommand {
        action: Action::SortAgents,
        name: "sort-agents",
        description: "Cycle the agent-list sort mode (active, updated, created, name)",
        // GLOBAL and display-only. The web's "Sort agents by" app-menu group
        // offers three keys as a one-shot reorder, not the TUI's five states.
    },
    PaletteCommand {
        action: Action::RemoveGitPane,
        name: "toggle-remove-git-pane",
        description: "Remove or restore the Changes pane entirely",
        // The web mirrors this as the `ui.show_changes_pane` preference plus a
        // live toggle in the Changes actions menu, not an app-menu entry.
    },
    PaletteCommand {
        action: Action::EditMacros,
        name: "edit-macros",
        description: "Edit text macros for interactive mode",
        // GLOBAL: editing macros is config-wide. The web's Configuration submenu
        // opens the macro editor, which saves the whole `[macros]` map.
    },
    PaletteCommand {
        action: Action::DebugInput,
        name: "input-debugging",
        description: "Open input event debugger to inspect keyboard and mouse events",
        // TUI-only: inspects raw terminal input events.
    },
    PaletteCommand {
        action: Action::ToggleDiffLineNumbers,
        name: "toggle-diff-line-numbers",
        description: "Toggle line numbers in diff view",
        // TUI-only: toggles the TUI diff overlay's gutters. The web renders diffs
        // in Monaco's DiffEditor, which manages its own line-number gutters.
    },
    PaletteCommand {
        action: Action::ResourceMonitor,
        name: "resource-monitor",
        description: "Show CPU and memory usage for dux and all running agents",
        // GLOBAL: the web's Task Manager reads the same per-process CPU and RSS
        // rows over `GET /api/v1/resources`.
    },
    PaletteCommand {
        action: Action::ToggleGithubIntegration,
        name: "toggle-github-integration",
        description: "Toggle GitHub PR integration",
        // The web exposes this as the `ui.github_integration` preference row,
        // which still writes through the same wire command.
    },
    PaletteCommand {
        action: Action::RecheckGithub,
        name: "recheck-github",
        description: "Re-check whether the gh CLI can be used, without restarting dux",
        // GLOBAL and parameter-free: the web's app menu has "Re-check GitHub"
        // under Configuration, reaching the same engine entry point.
    },
    PaletteCommand {
        action: Action::ToggleAlwaysShowTabs,
        name: "toggle-always-show-tabs",
        description: "Toggle always showing the agent tab strip, even with a single tab",
        // The web exposes this as a PREFERENCE row (ui.always_show_tab_strip in
        // the Preferences dialog), not an app-menu entry.
    },
    PaletteCommand {
        action: Action::ToggleHideFinishedPrs,
        name: "toggle-hide-finished-prs",
        description: "Toggle hiding merged and closed pull requests while an agent has an open one",
        // The web toggles it from the pull request bar's menu and a Preferences
        // row (ui.hide_finished_pull_requests), not an app-menu entry.
    },
    PaletteCommand {
        action: Action::ToggleTabReachesAgent,
        name: "toggle-tab-to-agent",
        description: "Toggle whether Tab reaches the agent instead of moving between panes",
        // The web exposes this as the `ui.tab_reaches_agent` preference row;
        // only the TUI acts on it.
    },
    PaletteCommand {
        action: Action::ToggleNerdFontIcons,
        name: "toggle-nerd-font-icons",
        description: "Toggle Nerd Font icons (needs a patched Nerd Font)",
        // TUI-only, but the web exposes the value as the `ui.nerd_font_icons`
        // preference row so it can be changed from a browser.
    },
    PaletteCommand {
        action: Action::ToggleRandomizedPetNameDefault,
        name: "toggle-randomized-pet-name-default",
        description: "Toggle whether new agent prompts start with a random pet name",
        // The web exposes this as the `defaults.enable_randomized_pet_name_by_default`
        // preference row; the new-agent dialog's checkbox is seeded from it.
    },
    PaletteCommand {
        action: Action::TogglePrBannerPosition,
        name: "toggle-pr-banner-position",
        description: "Move PR banner between top and bottom of agent pane",
        // The web exposes this as the `ui.pr_banner_position` preference row;
        // mobile always pins the banner to the top.
    },
    PaletteCommand {
        action: Action::ForceReconnectAgent,
        name: "force-reconnect-agent",
        description: "Force-reconnect the agent with a fresh session (no --continue)",
        // Per-session: web exposes "Force recreate agent…" in the agent menu,
        // gated by a confirmation dialog.
    },
    PaletteCommand {
        action: Action::RefreshChanges,
        name: "refresh-changes",
        description: "Recompute the selected agent's changed files right now",
        // Per-session: the web has the same action in the Changes pane's `⋯`
        // menu rather than the app menu, since it acts on the shown agent.
    },
    PaletteCommand {
        action: Action::RefreshPullRequests,
        name: "refresh-pull-requests",
        description: "Refresh the selected agent's pull request information from GitHub now",
        // Per-session: the web has the same action in the pull request bar's
        // menu rather than the app menu; the command line has none.
    },
    // ── Manual reordering ─────────────────────────────────────────
    // The TUI equivalent of the web's drag-to-reorder; no web counterpart.
    PaletteCommand {
        action: Action::MoveAgentUp,
        name: "move-agent-up",
        description: "Move the selected agent up one position (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveAgentDown,
        name: "move-agent-down",
        description: "Move the selected agent down one position (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveAgentTop,
        name: "move-agent-top",
        description: "Move the selected agent to the top (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveAgentBottom,
        name: "move-agent-bottom",
        description: "Move the selected agent to the bottom (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveTerminalUp,
        name: "move-terminal-up",
        description: "Move the selected terminal up one position (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveTerminalDown,
        name: "move-terminal-down",
        description: "Move the selected terminal down one position (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveTerminalTop,
        name: "move-terminal-top",
        description: "Move the selected terminal to the top (sorting becomes manual)",
    },
    PaletteCommand {
        action: Action::MoveTerminalBottom,
        name: "move-terminal-bottom",
        description: "Move the selected terminal to the bottom (sorting becomes manual)",
    },
];

/// Look up a palette command by the action it dispatches.
pub fn find_by_action(action: Action) -> Option<&'static PaletteCommand> {
    PALETTE_COMMANDS.iter().find(|c| c.action == action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in PALETTE_COMMANDS {
            assert!(
                seen.insert(c.name),
                "duplicate palette command name: {}",
                c.name
            );
        }
    }

    #[test]
    fn actions_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in PALETTE_COMMANDS {
            assert!(
                seen.insert(c.action),
                "duplicate palette command action for name: {}",
                c.name
            );
        }
    }
}
