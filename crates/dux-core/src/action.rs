//! The `Action` enum: dux's transport-agnostic command vocabulary.
//!
//! Every bindable or invokable action is an `Action`. `config_name` returns the
//! stable `snake_case` identifier used as the `[keys]` config key. The TUI's key
//! parsing, default key tables and runtime binding lookup live in the binary's
//! `keybindings` module, not here.

/// Unique identifier for every bindable action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    // Navigation
    /// Navigate down through projects, sessions, files, and lists.
    MoveDown,
    /// Navigate up through projects, sessions, files, and lists.
    MoveUp,
    // Projects pane
    /// Collapse or expand the selected project.
    ToggleProject,
    /// Create a new agent session (worktree).
    NewAgent,
    /// Create a new agent session from a GitHub pull request.
    NewAgentFromPr,
    /// Create a new agent from an existing git worktree.
    NewAgentFromWorktree,
    /// Manage a project: its actions, settings and base branch.
    ManageProjects,
    /// Remove a worktree dux manages for a project, and optionally its branch.
    ManageWorktrees,
    /// Filter the agent list by name, branch, project, or provider.
    FilterAgents,
    /// Fork the selected agent into a fresh worktree and session.
    ForkAgent,
    /// Swap the selected agent worktree to a different provider.
    ChangeAgentProvider,
    /// Change the global default provider used for new agent sessions in projects without an
    /// explicit project override.
    ChangeDefaultProvider,
    /// Change the selected project's default provider used for new agent sessions in that project
    /// only.
    ChangeProjectDefaultProvider,
    /// Focus the selected agent's pane. With the pane focused, this key types into a live agent and
    /// launches a dormant one.
    FocusAgent,
    /// Open the project browser.
    OpenProjectBrowser,
    /// Palette-only: open the clone form, which clones a repository as a new
    /// project and starts an agent on it. The web counterpart is "Clone a
    /// repository…" in the Add project menu.
    CloneProject,
    /// Copy the selected agent's directory.
    CopyPath,
    /// Open the selected agent's directory in the configured editor.
    OpenWorktreeInEditor,
    /// Open a picker and choose which editor should open the selected agent's directory.
    ChooseWorktreeEditor,
    /// Git pull the selected project checkout.
    RefreshProject,
    /// Check out the default branch for the selected project, and branch new worktrees from it.
    CheckoutProjectDefaultBranch,
    /// Pick any local or origin branch for the selected project to switch to, and branch new
    /// worktrees from it.
    ChangeProjectBaseBranch,
    /// Restart the CLI for the selected agent.
    ReconnectAgent,
    /// Delete the selected session and worktree; with an agent's terminal dock or a terminal
    /// row's shown tab focused, close that terminal instead, and on a terminal row in the
    /// agents list, close the whole row.
    DeleteSession,
    /// Close the selected terminal.
    CloseTerminal,
    // Agent pane
    /// Open the selected agent fullscreen, where keys go straight to the agent.
    InteractAgent,
    /// Open the first companion terminal for the selected agent, or launch a new one in the agent's
    /// directory if none exists.
    ShowTerminal,
    /// Cycle the selected agent's center pane between the agent alone, the agent with its
    /// terminal dock, and the dock alone.
    CycleTerminalLayout,
    // Agent tabs (Center-scope; non-interactive only)
    /// Focus the next tab of the selected agent.
    NextTab,
    /// Focus the previous tab of the selected agent.
    PrevTab,
    /// Add a tab to the selected agent (starts fresh).
    NewTab,
    /// Close the focused tab of the selected agent.
    CloseTab,
    /// Stop the focused tab of the selected agent; the tab stays, ready to start again.
    StopTab,
    /// Make the focused tab of the selected agent its first tab, the one that starts and resumes
    /// it.
    MakeTabFirst,
    /// Move the focused tab of the selected agent one place to the left.
    MoveTabLeft,
    /// Move the focused tab of the selected agent one place to the right.
    MoveTabRight,
    /// Focus tab 1 of the selected agent. Ships with no default key: most terminals send Ctrl-1 as
    /// a plain 1, so bind your own key here for direct access.
    SelectTab1,
    /// Focus tab 2 of the selected agent. Ships with no default key: most terminals send Ctrl-2 as
    /// Ctrl-Space, so bind your own key here for direct access.
    SelectTab2,
    /// Focus tab 3 of the selected agent. Ships with no default key: most terminals send Ctrl-3 as
    /// Escape, so bind your own key here for direct access.
    SelectTab3,
    /// Focus tab 4 of the selected agent. Ships with no default key: most terminals send the same
    /// byte for Ctrl-4 and Ctrl-\ (the macro bar), so bind your own key here for direct access.
    SelectTab4,
    /// Focus tab 5 of the selected agent. Ships with no default key: most terminals send the same
    /// byte for Ctrl-5 and Ctrl-] (remove the git pane), so bind your own key here for direct
    /// access.
    SelectTab5,
    /// Focus tab 6 of the selected agent.
    SelectTab6,
    /// Focus tab 7 of the selected agent.
    SelectTab7,
    /// Focus tab 8 of the selected agent. Ships with no default key: most terminals send Ctrl-8 as
    /// Backspace, so bind your own key here for direct access.
    SelectTab8,
    /// Focus tab 9 of the selected agent. Ships with no default key: most terminals send Ctrl-9 as
    /// a plain 9, so bind your own key here for direct access.
    SelectTab9,
    /// Open the macro command bar to send text macros. Works over the windowed agent pane and in
    /// fullscreen.
    OpenMacroBar,
    /// Open the pull request the band shows in the default browser.
    OpenCurrentPullRequest,
    /// Step the band to the agent's next pull request.
    NextPullRequest,
    /// Palette-only: show, order, attach and hide the selected agent's pull
    /// requests in one modal.
    PullRequests,
    /// Pull requests modal: attach a pull request to the agent.
    PullRequestsAttach,
    /// Pull requests modal: hide the selected pull request dux found, detach one
    /// you attached, or show a hidden one again. The row decides which.
    PullRequestHideOrDetach,
    /// Pull requests modal: show or hide the hidden pull requests.
    PullRequestsToggleHidden,
    /// Pull requests modal: switch between the pull requests and the branches.
    PullRequestsToggleView,
    /// Pull requests modal: switch between automatic order and your own.
    PullRequestsToggleSort,
    /// Pull requests modal: move the selected pull request up.
    PullRequestMoveUp,
    /// Pull requests modal: move the selected pull request down.
    PullRequestMoveDown,
    /// Pull requests modal: move the selected pull request to the top.
    PullRequestMoveTop,
    /// Toggle the agent pane between windowed and fullscreen. Windowed, typing reaches the agent
    /// while dux chords stay active; fullscreen, keys go straight to the agent.
    ToggleFullscreen,
    /// Scroll up one page in the agent output. Forwarded to the app itself when it owns the screen
    /// (see each provider's `forward_scroll`).
    ScrollPageUp,
    /// Scroll down one page in the agent output. Forwarded to the app itself when it owns the
    /// screen (see each provider's `forward_scroll`).
    ScrollPageDown,
    /// Scroll up one line in any scrollable view. In a typing agent pane this key reaches the agent
    /// until the view is scrolled back.
    ScrollLineUp,
    /// Scroll down one line in any scrollable view. In a typing agent pane this key reaches the
    /// agent until the view is scrolled back.
    ScrollLineDown,
    /// Exit scroll mode and jump to the latest output.
    ScrollToBottom,
    /// Jump to the top of the scrollback buffer.
    ScrollToTop,
    // Files pane (git staging)
    /// Open the selected file's diff, or expand or collapse the selected folder.
    OpenDiff,
    /// Stage or unstage the selected file, or a whole folder.
    StageUnstage,
    /// Commit staged changes.
    CommitChanges,
    /// Discard changes to the selected file, or delete an untracked folder.
    DiscardChanges,
    /// Open the commit message editor.
    EngageCommitInput,
    /// Push to remote.
    PushToRemote,
    /// Pull from remote.
    PullFromRemote,
    /// Start searching changed files in the files pane.
    SearchFiles,
    /// Jump to the next active search match in the files pane.
    SearchNext,
    // Commit message editor
    /// Exit the commit message editor.
    ExitCommitInput,
    // Global
    /// Focus the next pane.
    FocusNext,
    /// Focus the previous pane.
    FocusPrev,
    /// Open the command palette.
    OpenPalette,
    /// Enter resize mode to resize side panes.
    ToggleResizeMode,
    /// Toggle the projects sidebar.
    ToggleSidebar,
    /// Toggle the git pane.
    ToggleGitPane,
    /// Toggle the help overlay.
    ToggleHelp,
    /// Force a full terminal redraw.
    ForceRedraw,
    /// Quit the application.
    Quit,
    /// Close the current overlay or dialog.
    CloseOverlay,
    // Resize mode
    /// Grow the left pane width.
    ResizeGrow,
    /// Shrink the left pane width.
    ResizeShrink,
    // Overlays and dialogs
    /// Toggle search mode in search-capable lists and overlays.
    SearchToggle,
    /// Open path editor in the project browser.
    GoToPath,
    /// Exit typed-path mode in the project browser.
    ExitPathEditorOnProjectAdd,
    /// Open or navigate into the selected entry in the project browser.
    OpenEntry,
    /// Add the current directory as a project.
    AddCurrentDir,
    /// Open the selected startup command log file.
    OpenStartupCommandLogFile,
    /// Open the selected startup command log folder.
    OpenStartupCommandLogFolder,
    /// Confirm the selected action in a dialog.
    Confirm,
    /// Toggle between options in a confirmation dialog.
    ToggleSelection,
    /// Toggle the hovered runtime in the kill-running modal.
    ToggleMarked,
    // Palette-only (no direct keybinding)
    /// Open the kill-running modal for agents and companion terminals.
    KillRunning,
    /// Clear the message on the status line.
    ClearStatusLine,
    /// Ask the selected agent to shut down and wait the configured shutdown timeout before forcing
    /// it; it stays listed as Detached and can be resumed.
    DetachAgent,
    /// Check the selected agent's branch out again at the path its working copy used to occupy, for
    /// an agent whose working copy is gone from disk.
    RecreateWorkingCopy,
    /// Web-only: open the Monaco config.toml editor, reached from the web app
    /// menu's Configuration submenu. Has no TUI behavior (the TUI edits config
    /// via `dux config` and the configure-* commands) and no palette registry
    /// row, so the TUI never lists or dispatches it. The variant and its
    /// `BINDING_DEFS` entry stay because `config.rs::validate_keys` accepts a
    /// user `[keys]` action name only if it is present in that table.
    EditConfig,
    /// Web-only: open the Preferences dialog (browser tab title + favicon color
    /// plus the grouped ui/capabilities/defaults preferences), reached from the
    /// web app menu's cog. Has no TUI behavior (the TUI sets
    /// `config.server.title`/`favicon` via `dux config`) and no palette registry
    /// row. Kept for the same `validate_keys` reason as `EditConfig` above.
    RenameWebInstance,
    /// Spawn a new companion terminal in the selected agent's directory.
    NewTerminal,
    /// Palette-only: open the project chooser to pick a project, then spawn a
    /// project-owned terminal at that project's repo root. Distinct from
    /// `NewTerminal`, which is agent-scoped. No default keybinding.
    NewProjectTerminal,
    /// Palette-only: spawn a terminal that belongs to nothing, in the user's
    /// home directory. Distinct from `NewTerminal` (agent-scoped) and
    /// `NewProjectTerminal` (project-scoped): this one needs nothing selected
    /// and no owner to exist. No default keybinding.
    NewStandaloneTerminal,
    /// Open another shell as a new tab of the selected project or standalone
    /// terminal row. No default keybinding.
    NewTerminalRowTab,
    /// Close every tab of the selected project or standalone terminal row,
    /// after one confirmation. No default keybinding.
    CloseTerminalRow,
    /// Ask for a name and run an agent in a new folder dux creates for it, with
    /// a way to a folder the user already has instead. Distinct from
    /// `NewAgent`, which creates a branch and a worktree inside a project: this
    /// one belongs to no project, and dux never moves or removes a folder the
    /// user chose for it.
    ///
    /// Reachable from the palette, from anywhere in the agents pane, and from
    /// inside the NEW-AGENT project chooser, where it answers "none of these". It
    /// is inert in that modal's other intents, which ask a different question.
    NewStandaloneAgent,
    /// Rename the selected agent session.
    RenameSession,
    /// Remove the selected project and its sessions.
    DeleteProject,
    /// Remove project from app (keeps files on disk).
    RemoveProject,
    /// Cycle the agent-list sort mode (active, updated, created, name).
    SortAgents,
    /// Remove or restore the git pane.
    RemoveGitPane,
    /// Open the text macros editor.
    EditMacros,
    /// Create a new macro from the macro list.
    NewMacro,
    /// Delete the highlighted macro from the macro list.
    DeleteMacro,
    /// Empty the focused full-text field (a modal body, or the commit message).
    ClearTextField,
    /// Open input event debugger to inspect keyboard and mouse events.
    DebugInput,
    /// Toggle line numbers in diff view.
    ToggleDiffLineNumbers,
    /// Show CPU and memory usage for dux and all running agents.
    ResourceMonitor,
    /// Toggle GitHub PR integration.
    ToggleGithubIntegration,
    /// Ask the gh CLI again whether GitHub features can be used, without restarting dux.
    RecheckGithub,
    /// Toggle auto-copying selected text in the web terminal.
    ToggleCopyOnSelect,
    /// Toggle startup auto-reopen for agents in the selected project.
    ToggleProjectAutoReopenAgents,
    /// Toggle startup auto-reopen for the selected agent.
    ToggleAgentAutoReopen,
    /// Configure the selected project's startup command for newly created agents.
    ConfigureStartupCommand,
    /// Configure environment variables for every project's agents and terminals.
    ConfigureGlobalEnv,
    /// Configure the selected project's environment variables for agents and terminals.
    ConfigureProjectEnv,
    /// Rerun the selected agent's project startup command.
    RerunStartupCommandOnAgent,
    /// Open startup command logs for the selected agent or project.
    ReadStartupCommandLogs,
    /// Toggle whether the agent name prompt starts with a random pet name.
    ToggleRandomizedPetNameDefault,
    /// Move PR banner between top and bottom of agent pane.
    TogglePrBannerPosition,
    /// Restart the agent without resuming the prior session.
    ForceReconnectAgent,
    /// Palette-only: recompute the selected agent's changed files right now.
    /// dux polls for changes a user makes outside it (from a terminal, say),
    /// so this is the way to stop waiting for the next poll. No default
    /// keybinding.
    RefreshChanges,
    /// Open a picker to switch the dux color theme.
    ChangeTheme,
    /// Reload the configuration file.
    ReloadConfig,
    /// Tear down the TUI and serve the dux web UI over the same agents.
    StartWebServer,
    /// Palette-only: start serving the web UI in the BACKGROUND, with the
    /// terminal UI still running. Distinct from `StartWebServer`, which hands the
    /// terminal over to the server instead.
    StartBackgroundServer,
    /// Palette-only: stop the background web server, leaving every agent running.
    StopBackgroundServer,
    /// Palette-only: open the server log viewer full-screen over the terminal UI
    /// while it serves in the background.
    ViewServerLog,
    /// Palette-only: open the `[server] tailscale` picker. The web counterpart is
    /// the Preferences dialog's Tailscale row.
    SetTailscaleMode,
    /// Toggle always showing the agent tab strip, even with a single tab.
    ToggleAlwaysShowTabs,
    /// Toggle hiding finished pull requests while an agent shows a live one.
    ToggleHideFinishedPrs,
    /// Flip `ui.tab_reaches_agent`: whether the typeable center pane sends Tab
    /// and Shift-Tab to the agent instead of cycling panes with them.
    ToggleTabReachesAgent,
    /// Flip `ui.nerd_font_icons`: whether the terminal UI draws its icons from a
    /// Nerd Font instead of the plain Unicode set. TUI-only.
    ToggleNerdFontIcons,
    /// Open the read-only Agent Info modal for the focused agent (name, provider,
    /// branch lineage, worktree, status).
    OpenAgentInfo,
    /// Open the first-run welcome screen on demand. Palette-only (no default
    /// keybinding). Works even when `[ui] disable_automated_welcome_screen` is
    /// set: that flag suppresses only the AUTOMATIC showing.
    ShowWelcomeScreen,
    /// Open the what's-new screen for the running version on demand, fetching the
    /// release notes if they are not cached. Palette-only (no default
    /// keybinding). Works even when `[ui] disable_release_notes` is set, and
    /// fetches regardless: that flag governs the automatic screen, not this one's
    /// contents.
    ShowReleaseNotes,
    // Manual reordering (the TUI equivalent of the web's drag-to-reorder). Each
    // moves the selected agent/terminal in the sidebar and switches the sort to
    // manual. Palette-only (no default keybinding).
    /// Move the selected agent up one position (switches sorting to manual).
    MoveAgentUp,
    /// Move the selected agent down one position (switches sorting to manual).
    MoveAgentDown,
    /// Move the selected agent to the top (switches sorting to manual).
    MoveAgentTop,
    /// Move the selected agent to the bottom (switches sorting to manual).
    MoveAgentBottom,
    /// Move the selected terminal up one position (switches sorting to manual).
    MoveTerminalUp,
    /// Move the selected terminal down one position (switches sorting to manual).
    MoveTerminalDown,
    /// Move the selected terminal to the top (switches sorting to manual).
    MoveTerminalTop,
    /// Move the selected terminal to the bottom (switches sorting to manual).
    MoveTerminalBottom,
}

impl Action {
    /// The `snake_case` config key for this action.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Action in an exhaustive match, so a new action does not compile until it is answered here"
    )]
    pub fn config_name(self) -> &'static str {
        match self {
            Action::MoveDown => "move_down",
            Action::MoveUp => "move_up",
            Action::ToggleProject => "toggle_project",
            Action::NewAgent => "new_agent",
            Action::NewAgentFromPr => "new_agent_from_pr",
            Action::NewAgentFromWorktree => "new_agent_from_worktree",
            Action::ManageProjects => "manage_projects",
            Action::ManageWorktrees => "manage_worktrees",
            Action::FilterAgents => "filter_agents",
            Action::ForkAgent => "fork_agent",
            Action::ChangeAgentProvider => "change_agent_provider",
            Action::ChangeDefaultProvider => "change_default_provider",
            Action::ChangeProjectDefaultProvider => "change_project_default_provider",
            Action::FocusAgent => "focus_agent",
            Action::OpenProjectBrowser => "open_project_browser",
            Action::CloneProject => "clone_project",
            Action::CopyPath => "copy_path",
            Action::OpenWorktreeInEditor => "open_worktree_in_editor",
            Action::ChooseWorktreeEditor => "choose_worktree_editor",
            Action::RefreshProject => "refresh_project",
            Action::CheckoutProjectDefaultBranch => "checkout_project_default_branch",
            Action::ChangeProjectBaseBranch => "change_project_base_branch",
            Action::ReconnectAgent => "reconnect_agent",
            Action::DeleteSession => "delete_session",
            Action::CloseTerminal => "close_terminal",
            Action::InteractAgent => "interact_agent",
            Action::ShowTerminal => "show_terminal",
            Action::CycleTerminalLayout => "cycle_terminal_layout",
            Action::NextTab => "next_tab",
            Action::PrevTab => "prev_tab",
            Action::NewTab => "new_tab",
            Action::CloseTab => "close_tab",
            Action::StopTab => "stop_tab",
            Action::MakeTabFirst => "make_tab_first",
            Action::MoveTabLeft => "move_tab_left",
            Action::MoveTabRight => "move_tab_right",
            Action::SelectTab1 => "select_tab_1",
            Action::SelectTab2 => "select_tab_2",
            Action::SelectTab3 => "select_tab_3",
            Action::SelectTab4 => "select_tab_4",
            Action::SelectTab5 => "select_tab_5",
            Action::SelectTab6 => "select_tab_6",
            Action::SelectTab7 => "select_tab_7",
            Action::SelectTab8 => "select_tab_8",
            Action::SelectTab9 => "select_tab_9",
            Action::OpenMacroBar => "open_macro_bar",
            Action::OpenCurrentPullRequest => "open_current_pull_request",
            Action::NextPullRequest => "next_pull_request",
            Action::PullRequests => "pull_requests",
            Action::PullRequestsAttach => "pull_requests_attach",
            Action::PullRequestHideOrDetach => "pull_request_hide_or_detach",
            Action::PullRequestsToggleHidden => "pull_requests_toggle_hidden",
            Action::PullRequestsToggleView => "pull_requests_toggle_view",
            Action::PullRequestsToggleSort => "pull_requests_toggle_sort",
            Action::PullRequestMoveUp => "pull_request_move_up",
            Action::PullRequestMoveDown => "pull_request_move_down",
            Action::PullRequestMoveTop => "pull_request_move_top",
            Action::ToggleFullscreen => "toggle_fullscreen",
            Action::ScrollPageUp => "scroll_page_up",
            Action::ScrollPageDown => "scroll_page_down",
            Action::ScrollLineUp => "scroll_line_up",
            Action::ScrollLineDown => "scroll_line_down",
            Action::ScrollToBottom => "scroll_to_bottom",
            Action::ScrollToTop => "scroll_to_top",
            Action::OpenDiff => "open_diff",
            Action::StageUnstage => "stage_unstage",
            Action::CommitChanges => "commit_changes",
            Action::DiscardChanges => "discard_changes",
            Action::EngageCommitInput => "engage_commit_input",
            Action::PushToRemote => "push_to_remote",
            Action::PullFromRemote => "pull_from_remote",
            Action::SearchFiles => "search_files",
            Action::SearchNext => "search_next",
            Action::ExitCommitInput => "exit_commit_input",
            Action::FocusNext => "focus_next",
            Action::FocusPrev => "focus_prev",
            Action::OpenPalette => "open_palette",
            Action::ToggleResizeMode => "toggle_resize_mode",
            Action::ToggleSidebar => "toggle_sidebar",
            Action::ToggleGitPane => "toggle_git_pane",
            Action::ToggleHelp => "toggle_help",
            Action::Quit => "quit",
            Action::CloseOverlay => "close_overlay",
            Action::ResizeGrow => "resize_grow",
            Action::ResizeShrink => "resize_shrink",
            Action::SearchToggle => "search_toggle",
            Action::GoToPath => "go_to_path",
            Action::ExitPathEditorOnProjectAdd => "exit_path_editor_on_project_add",
            Action::OpenEntry => "open_entry",
            Action::AddCurrentDir => "add_current_dir",
            Action::OpenStartupCommandLogFile => "open_startup_command_log_file",
            Action::OpenStartupCommandLogFolder => "open_startup_command_log_folder",
            Action::Confirm => "confirm",
            Action::ToggleSelection => "toggle_selection",
            Action::ToggleMarked => "toggle_marked",
            Action::KillRunning => "kill_running",
            Action::ClearStatusLine => "clear_status_line",
            Action::DetachAgent => "detach_agent",
            Action::RecreateWorkingCopy => "recreate_working_copy",
            Action::EditConfig => "edit_config",
            Action::RenameWebInstance => "rename_web_instance",
            Action::NewTerminal => "new_terminal",
            Action::NewProjectTerminal => "new_project_terminal",
            Action::NewStandaloneTerminal => "new_standalone_terminal",
            Action::NewTerminalRowTab => "new_terminal_row_tab",
            Action::CloseTerminalRow => "close_terminal_row",
            Action::NewStandaloneAgent => "new_standalone_agent",
            Action::RenameSession => "rename_session",
            Action::DeleteProject => "delete_project",
            Action::RemoveProject => "remove_project",
            Action::SortAgents => "sort_agents",
            Action::ForceRedraw => "force_redraw",
            Action::RemoveGitPane => "remove_git_pane",
            Action::EditMacros => "edit_macros",
            Action::NewMacro => "new_macro",
            Action::DeleteMacro => "delete_macro",
            Action::ClearTextField => "clear_text_field",
            Action::DebugInput => "debug_input",
            Action::ToggleDiffLineNumbers => "toggle_diff_line_numbers",
            Action::ResourceMonitor => "resource_monitor",
            Action::ToggleGithubIntegration => "toggle_github_integration",
            Action::RecheckGithub => "recheck_github",
            Action::ToggleCopyOnSelect => "toggle_copy_on_select",
            Action::ToggleProjectAutoReopenAgents => "toggle_project_auto_reopen_agents",
            Action::ToggleAgentAutoReopen => "toggle_agent_auto_reopen",
            Action::ConfigureStartupCommand => "configure_startup_command",
            Action::ConfigureGlobalEnv => "configure_global_env",
            Action::ConfigureProjectEnv => "configure_project_env",
            Action::RerunStartupCommandOnAgent => "rerun_startup_command_on_agent",
            Action::ReadStartupCommandLogs => "read_startup_command_logs",
            Action::ToggleRandomizedPetNameDefault => "toggle_randomized_pet_name_default",
            Action::TogglePrBannerPosition => "toggle_pr_banner_position",
            Action::ForceReconnectAgent => "force_reconnect_agent",
            Action::RefreshChanges => "refresh_changes",
            Action::ChangeTheme => "change_theme",
            Action::ReloadConfig => "reload_config",
            Action::StartWebServer => "start_web_server",
            Action::StartBackgroundServer => "start_background_server",
            Action::StopBackgroundServer => "stop_background_server",
            Action::ViewServerLog => "view_server_log",
            Action::SetTailscaleMode => "set_tailscale_mode",
            Action::ToggleAlwaysShowTabs => "toggle_always_show_tabs",
            Action::ToggleHideFinishedPrs => "toggle_hide_finished_prs",
            Action::ToggleTabReachesAgent => "toggle_tab_reaches_agent",
            Action::ToggleNerdFontIcons => "toggle_nerd_font_icons",
            Action::OpenAgentInfo => "open_agent_info",
            Action::ShowWelcomeScreen => "show_welcome_screen",
            Action::ShowReleaseNotes => "show_release_notes",
            Action::MoveAgentUp => "move_agent_up",
            Action::MoveAgentDown => "move_agent_down",
            Action::MoveAgentTop => "move_agent_top",
            Action::MoveAgentBottom => "move_agent_bottom",
            Action::MoveTerminalUp => "move_terminal_up",
            Action::MoveTerminalDown => "move_terminal_down",
            Action::MoveTerminalTop => "move_terminal_top",
            Action::MoveTerminalBottom => "move_terminal_bottom",
        }
    }

    /// Human description used as a TOML comment in the config file.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Action in an exhaustive match, so a new action does not compile until it is answered here"
    )]
    pub fn config_description(self) -> &'static str {
        match self {
            Action::MoveDown => "Navigate down through projects, sessions, files, and lists.",
            Action::MoveUp => "Navigate up through projects, sessions, files, and lists.",
            Action::ToggleProject => "Collapse or expand the selected project.",
            Action::NewAgent => "Create a new agent session (worktree).",
            Action::NewAgentFromPr => "Create a new agent session from a GitHub pull request.",
            Action::NewAgentFromWorktree => "Create a new agent from an existing git worktree.",
            Action::ManageProjects => "Manage a project: its actions, settings and base branch.",
            Action::ManageWorktrees => {
                "Remove a worktree dux manages for a project, and optionally its branch."
            }
            Action::FilterAgents => "Filter the agent list by name, branch, project, or provider.",
            Action::ForkAgent => "Fork the selected agent into a fresh worktree and session.",
            Action::ChangeAgentProvider => {
                "Swap the selected agent worktree to a different provider."
            }
            Action::ChangeDefaultProvider => {
                "Change the global default provider used for new agent sessions in projects without an explicit project override."
            }
            Action::ChangeProjectDefaultProvider => {
                "Change the selected project's default provider used for new agent sessions in that project only."
            }
            Action::FocusAgent => {
                "Focus the selected agent's pane. With the pane focused, this key types into a live agent and launches a dormant one."
            }
            Action::OpenProjectBrowser => "Open the project browser.",
            Action::CloneProject => "Clone a repository as a new project and start an agent on it.",
            // "Directory" rather than "worktree": these act on the agent's
            // working directory, which is a worktree dux made for a managed
            // agent and the user's own folder for a standalone one. Both work.
            Action::CopyPath => "Copy the selected agent's directory.",
            Action::OpenWorktreeInEditor => {
                "Open the selected agent's directory in the configured editor."
            }
            Action::ChooseWorktreeEditor => {
                "Open a picker and choose which editor should open the selected agent's directory."
            }
            Action::RefreshProject => "Git pull the selected project checkout.",
            Action::CheckoutProjectDefaultBranch => {
                "Check out the default branch for the selected project, and branch new worktrees from it."
            }
            Action::ChangeProjectBaseBranch => {
                "Pick any local or origin branch for the selected project to switch to, and branch new worktrees from it."
            }
            Action::ReconnectAgent => "Restart the CLI for the selected agent.",
            Action::DeleteSession => {
                "Delete the selected session and worktree; with an agent's terminal dock or a terminal row's shown tab focused, close that terminal instead, and on a terminal row in the agents list, close the whole row."
            }
            Action::CloseTerminal => {
                "Close the selected terminal. A row under its old name, delete_terminal, is read as this one."
            }
            Action::InteractAgent => {
                "Open the selected agent fullscreen, where keys go straight to the agent."
            }
            Action::ShowTerminal => {
                "Open the first companion terminal for the selected agent, or launch a new one in the agent's directory if none exists."
            }
            Action::CycleTerminalLayout => {
                "Cycle the selected agent's center pane between the agent alone, the agent with its terminal dock, and the dock alone."
            }
            Action::NextTab => {
                "Focus the next tab of the selected agent, or its next terminal while its terminal dock has focus."
            }
            Action::PrevTab => {
                "Focus the previous tab of the selected agent, or its previous terminal while its terminal dock has focus."
            }
            Action::NewTab => "Add a tab to the selected agent (starts fresh).",
            Action::CloseTab => "Close the focused tab of the selected agent.",
            Action::StopTab => {
                "Stop the focused tab of the selected agent; the tab stays, ready to start again."
            }
            Action::MakeTabFirst => {
                "Make the focused tab of the selected agent its first tab, the one that starts and resumes it; nothing restarts."
            }
            Action::MoveTabLeft => {
                "Move the focused tab of the selected agent one place left, or its terminal while its terminal dock has focus."
            }
            Action::MoveTabRight => {
                "Move the focused tab of the selected agent one place right, or its terminal while its terminal dock has focus."
            }
            Action::SelectTab1 => {
                "Focus tab 1 of the selected agent. Ships with no default key: most terminals send Ctrl-1 as a plain 1, so bind your own key here for direct access."
            }
            Action::SelectTab2 => {
                "Focus tab 2 of the selected agent. Ships with no default key: most terminals send Ctrl-2 as Ctrl-Space, so bind your own key here for direct access."
            }
            Action::SelectTab3 => {
                "Focus tab 3 of the selected agent. Ships with no default key: most terminals send Ctrl-3 as Escape, so bind your own key here for direct access."
            }
            Action::SelectTab4 => {
                "Focus tab 4 of the selected agent. Ships with no default key: most terminals send the same byte for Ctrl-4 and Ctrl-\\ (the macro bar), so bind your own key here for direct access."
            }
            Action::SelectTab5 => {
                "Focus tab 5 of the selected agent. Ships with no default key: most terminals send the same byte for Ctrl-5 and Ctrl-] (remove the git pane), so bind your own key here for direct access."
            }
            Action::SelectTab6 => "Focus tab 6 of the selected agent.",
            Action::SelectTab7 => "Focus tab 7 of the selected agent.",
            Action::SelectTab8 => {
                "Focus tab 8 of the selected agent. Ships with no default key: most terminals send Ctrl-8 as Backspace, so bind your own key here for direct access."
            }
            Action::SelectTab9 => {
                "Focus tab 9 of the selected agent. Ships with no default key: most terminals send Ctrl-9 as a plain 9, so bind your own key here for direct access."
            }
            Action::NewTerminal => {
                "Spawn a new companion terminal in the selected agent's directory."
            }
            Action::NewProjectTerminal => "Open a terminal at the repo root of a project you pick.",
            Action::NewStandaloneTerminal => {
                "Open a standalone terminal in your home directory, belonging to no project or agent."
            }
            Action::NewTerminalRowTab => {
                "Open another shell as a new tab of the selected project or standalone terminal row."
            }
            Action::CloseTerminalRow => {
                "Close every tab of the selected project or standalone terminal row, after one confirmation."
            }
            Action::NewStandaloneAgent => {
                "Start an agent that belongs to no project: give it a name and dux creates a folder for it, or run it in a folder you already have. It gets no branch and no worktree."
            }
            Action::OpenMacroBar => {
                "Open the macro command bar to send text macros. Works over the windowed agent pane and in fullscreen."
            }
            Action::OpenCurrentPullRequest => {
                "Open the pull request the band shows in the default browser."
            }
            Action::NextPullRequest => {
                "Step the band to the agent's next pull request. While you type to the agent the key reaches the agent instead."
            }
            Action::PullRequests => {
                "Show, order, attach and hide the selected agent's pull requests."
            }
            Action::PullRequestsAttach => "Pull requests: attach a pull request to the agent.",
            Action::PullRequestHideOrDetach => {
                "Pull requests: hide the selected one dux found, detach one you attached, or show a hidden one again."
            }
            Action::PullRequestsToggleHidden => "Pull requests: show or hide the hidden ones.",
            Action::PullRequestsToggleView => {
                "Pull requests: switch between the pull requests and the branches."
            }
            Action::PullRequestsToggleSort => {
                "Pull requests: switch between automatic order and your own."
            }
            Action::PullRequestMoveUp => "Pull requests: move the selected one up.",
            Action::PullRequestMoveDown => "Pull requests: move the selected one down.",
            Action::PullRequestMoveTop => "Pull requests: move the selected one to the top.",
            Action::ToggleFullscreen => {
                "Toggle the agent pane between windowed and fullscreen. Windowed, typing reaches the agent while dux chords stay active; fullscreen, keys go straight to the agent."
            }
            Action::ScrollPageUp => {
                "Scroll up one page in the agent output. Forwarded to the app itself when it owns the screen (see each provider's forward_scroll)."
            }
            Action::ScrollPageDown => {
                "Scroll down one page in the agent output. Forwarded to the app itself when it owns the screen (see each provider's forward_scroll)."
            }
            Action::ScrollLineUp => {
                "Scroll up one line in any scrollable view. In a typing agent pane this key reaches the agent until the view is scrolled back."
            }
            Action::ScrollLineDown => {
                "Scroll down one line in any scrollable view. In a typing agent pane this key reaches the agent until the view is scrolled back."
            }
            Action::ScrollToBottom => "Exit scroll mode and jump to the latest output.",
            Action::ScrollToTop => "Jump to the top of the scrollback buffer.",
            Action::OpenDiff => {
                "Open the selected file's diff, or expand or collapse the selected folder."
            }
            Action::StageUnstage => "Stage or unstage the selected file, or a whole folder.",
            Action::CommitChanges => "Commit staged changes.",
            Action::DiscardChanges => {
                "Discard changes to the selected file, or delete an untracked folder."
            }
            Action::EngageCommitInput => "Open the commit message editor.",
            Action::PushToRemote => "Push to remote.",
            Action::PullFromRemote => "Pull from remote.",
            Action::SearchFiles => "Start searching changed files in the files pane.",
            Action::SearchNext => "Jump to the next active search match in the files pane.",
            Action::ExitCommitInput => "Exit the commit message editor.",
            Action::FocusNext => "Focus the next pane.",
            Action::FocusPrev => "Focus the previous pane.",
            Action::OpenPalette => "Open the command palette.",
            Action::ToggleResizeMode => "Enter resize mode to resize side panes.",
            Action::ToggleSidebar => "Toggle the projects sidebar.",
            Action::ToggleGitPane => "Toggle the git pane.",
            Action::ToggleHelp => "Toggle the help overlay.",
            Action::Quit => "Quit the application.",
            Action::CloseOverlay => "Close the current overlay or dialog.",
            Action::ResizeGrow => "Grow the left pane width.",
            Action::ResizeShrink => "Shrink the left pane width.",
            Action::SearchToggle => "Toggle search mode in search-capable lists and overlays.",
            Action::GoToPath => "Open path editor in the project browser.",
            Action::ExitPathEditorOnProjectAdd => "Exit typed-path mode in the project browser.",
            Action::OpenEntry => "Open or navigate into the selected entry in the project browser.",
            Action::AddCurrentDir => "Add the current directory as a project.",
            Action::OpenStartupCommandLogFile => "Open the selected startup command log file.",
            Action::OpenStartupCommandLogFolder => "Open the selected startup command log folder.",
            Action::Confirm => "Confirm the selected action in a dialog.",
            Action::ToggleSelection => "Toggle between options in a confirmation dialog.",
            Action::ToggleMarked => "Toggle the hovered runtime in the kill-running modal.",
            Action::KillRunning => {
                "Open the kill-running modal for agents and companion terminals."
            }
            Action::ClearStatusLine => "Clear the message on the status line.",
            Action::DetachAgent => {
                "Ask the selected agent to shut down and wait the configured shutdown \
                 timeout before forcing it; it stays listed as Detached and can be resumed."
            }
            Action::RecreateWorkingCopy => {
                "Check the selected agent's branch out again at the path its working copy used \
                 to occupy, for an agent whose working copy is gone from disk."
            }
            Action::EditConfig => "Edit config.toml in an editor.",
            Action::RenameWebInstance => {
                "Rename this dux instance (browser tab title + favicon color)."
            }
            Action::RenameSession => "Rename the selected agent session.",
            Action::DeleteProject => "Remove the selected project and its sessions.",
            Action::RemoveProject => "Remove project from app (keeps files on disk).",
            Action::SortAgents => {
                "Cycle the agent-list sort mode (active, updated, created, name)."
            }
            Action::ForceRedraw => "Force a full terminal redraw.",
            Action::RemoveGitPane => "Remove or restore the git pane.",
            Action::EditMacros => "Open the text macros editor.",
            Action::NewMacro => "Create a new macro from the macro list.",
            Action::DeleteMacro => "Delete the highlighted macro from the macro list.",
            Action::ClearTextField => {
                "Empty the focused full-text field: a modal body, or the commit message."
            }
            Action::DebugInput => "Open input event debugger to inspect keyboard and mouse events.",
            Action::ToggleDiffLineNumbers => "Toggle line numbers in diff view.",
            Action::ResourceMonitor => "Show CPU and memory usage for dux and all running agents.",
            Action::ToggleGithubIntegration => "Toggle GitHub PR integration.",
            Action::RecheckGithub => {
                "Ask the gh CLI again whether GitHub features can be used, without restarting dux."
            }
            Action::ToggleCopyOnSelect => "Toggle auto-copying selected text in the web terminal.",
            Action::ToggleProjectAutoReopenAgents => {
                "Toggle startup auto-reopen for agents in the selected project."
            }
            Action::ToggleAgentAutoReopen => "Toggle startup auto-reopen for the selected agent.",
            Action::ConfigureStartupCommand => {
                "Configure the selected project's startup command for newly created agents."
            }
            Action::ConfigureGlobalEnv => {
                "Configure environment variables for every project's agents and terminals."
            }
            Action::ConfigureProjectEnv => {
                "Configure the selected project's environment variables for agents and terminals."
            }
            Action::RerunStartupCommandOnAgent => {
                "Rerun the selected agent's project startup command."
            }
            Action::ReadStartupCommandLogs => {
                "Open startup command logs for the selected agent or project."
            }
            Action::ToggleRandomizedPetNameDefault => {
                "Toggle whether the agent name prompt starts with a random pet name."
            }
            Action::TogglePrBannerPosition => {
                "Move PR banner between top and bottom of agent pane."
            }
            Action::ForceReconnectAgent => "Restart the agent without resuming the prior session.",
            Action::RefreshChanges => {
                "Recompute the selected agent's changed files without waiting for the next poll."
            }
            Action::ChangeTheme => "Open a picker to switch the dux color theme.",
            Action::ReloadConfig => "Reload the configuration file.",
            Action::StartWebServer => {
                "Tear down the TUI and serve the dux web UI over the same agents."
            }
            Action::StartBackgroundServer => {
                "Serve the dux web UI in the background while the TUI keeps running."
            }
            Action::StopBackgroundServer => {
                "Stop serving the web UI in the background; agents keep running."
            }
            Action::ViewServerLog => {
                "Show the server's log full-screen: the last lines of server.log, then live."
            }
            Action::SetTailscaleMode => {
                "Choose whether dux binds your Tailscale address: auto, yes, or no."
            }
            Action::ToggleAlwaysShowTabs => {
                "Toggle always showing the agent tab strip, even with a single tab."
            }
            Action::ToggleHideFinishedPrs => {
                "Toggle hiding merged and closed pull requests while an agent has an open or draft one."
            }
            Action::ToggleTabReachesAgent => {
                "Toggle whether Tab and Shift-Tab reach the agent instead of moving between panes."
            }
            Action::ToggleNerdFontIcons => {
                "Toggle Nerd Font icons for dux's own sidebar, header and dialogs (needs a patched Nerd Font)."
            }
            Action::OpenAgentInfo => {
                "Show the selected agent's details: provider, branch lineage, worktree, and status."
            }
            Action::ShowWelcomeScreen => "Open the dux welcome screen.",
            Action::ShowReleaseNotes => "Open the release notes for the running dux version.",
            Action::MoveAgentUp => {
                "Move the selected agent up one position (switches sorting to manual)."
            }
            Action::MoveAgentDown => {
                "Move the selected agent down one position (switches sorting to manual)."
            }
            Action::MoveAgentTop => {
                "Move the selected agent to the top (switches sorting to manual)."
            }
            Action::MoveAgentBottom => {
                "Move the selected agent to the bottom (switches sorting to manual)."
            }
            Action::MoveTerminalUp => {
                "Move the selected terminal up one position (switches sorting to manual)."
            }
            Action::MoveTerminalDown => {
                "Move the selected terminal down one position (switches sorting to manual)."
            }
            Action::MoveTerminalTop => {
                "Move the selected terminal to the top (switches sorting to manual)."
            }
            Action::MoveTerminalBottom => {
                "Move the selected terminal to the bottom (switches sorting to manual)."
            }
        }
    }

    /// Help section name for the help overlay.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per Action in an exhaustive match, so a new action does not compile until it is answered here"
    )]
    pub fn help_section(self) -> Option<&'static str> {
        match self {
            Action::MoveDown
            | Action::MoveUp
            | Action::ToggleProject
            | Action::NewAgent
            | Action::NewAgentFromWorktree
            | Action::NewStandaloneAgent
            | Action::FilterAgents
            | Action::ForkAgent
            | Action::ChangeAgentProvider
            | Action::FocusAgent
            | Action::OpenProjectBrowser
            | Action::CopyPath
            | Action::OpenWorktreeInEditor
            | Action::ChooseWorktreeEditor
            | Action::RefreshProject
            | Action::CheckoutProjectDefaultBranch
            | Action::ChangeProjectBaseBranch
            | Action::InteractAgent
            | Action::ReconnectAgent
            | Action::DeleteSession
            | Action::CloseTerminal => Some("Projects pane"),
            Action::NewAgentFromPr
            | Action::ManageProjects
            | Action::ManageWorktrees
            | Action::KillRunning
            | Action::ClearStatusLine
            | Action::DetachAgent
            | Action::RecreateWorkingCopy
            | Action::EditConfig
            | Action::RenameWebInstance
            | Action::NewTerminal
            | Action::NewProjectTerminal
            | Action::NewStandaloneTerminal
            | Action::NewTerminalRowTab
            | Action::CloseTerminalRow
            | Action::RenameSession
            | Action::DeleteProject
            | Action::RemoveProject
            | Action::SortAgents
            | Action::EditMacros
            | Action::DebugInput
            | Action::ToggleDiffLineNumbers
            | Action::ResourceMonitor
            | Action::ToggleGithubIntegration
            | Action::RecheckGithub
            | Action::ToggleCopyOnSelect
            | Action::ToggleProjectAutoReopenAgents
            | Action::ToggleAgentAutoReopen
            | Action::ConfigureStartupCommand
            | Action::ConfigureGlobalEnv
            | Action::ConfigureProjectEnv
            | Action::RerunStartupCommandOnAgent
            | Action::ReadStartupCommandLogs
            | Action::ToggleRandomizedPetNameDefault
            | Action::TogglePrBannerPosition
            | Action::ForceReconnectAgent
            | Action::PullRequests
            | Action::RefreshChanges
            | Action::ChangeDefaultProvider
            | Action::ChangeProjectDefaultProvider
            | Action::ChangeTheme
            | Action::ReloadConfig
            | Action::StartWebServer
            | Action::StartBackgroundServer
            | Action::StopBackgroundServer
            | Action::ViewServerLog
            | Action::SetTailscaleMode
            | Action::CloneProject
            | Action::ToggleAlwaysShowTabs
            | Action::ToggleHideFinishedPrs
            | Action::ToggleTabReachesAgent
            | Action::ToggleNerdFontIcons
            | Action::OpenAgentInfo
            | Action::ShowWelcomeScreen
            | Action::ShowReleaseNotes
            | Action::MoveAgentUp
            | Action::MoveAgentDown
            | Action::MoveAgentTop
            | Action::MoveAgentBottom
            | Action::MoveTerminalUp
            | Action::MoveTerminalDown
            | Action::MoveTerminalTop
            | Action::MoveTerminalBottom => None,
            Action::OpenMacroBar
            | Action::OpenCurrentPullRequest
            | Action::NextPullRequest
            | Action::ToggleFullscreen
            | Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ShowTerminal
            | Action::CycleTerminalLayout
            | Action::NextTab
            | Action::PrevTab
            | Action::NewTab
            | Action::CloseTab
            | Action::StopTab
            | Action::MakeTabFirst
            | Action::MoveTabLeft
            | Action::MoveTabRight
            | Action::SelectTab1
            | Action::SelectTab2
            | Action::SelectTab3
            | Action::SelectTab4
            | Action::SelectTab5
            | Action::SelectTab6
            | Action::SelectTab7
            | Action::SelectTab8
            | Action::SelectTab9 => Some("Agent pane"),
            Action::ScrollLineUp
            | Action::ScrollLineDown
            | Action::ScrollToBottom
            | Action::ScrollToTop => Some("Scrolling"),
            Action::OpenDiff
            | Action::StageUnstage
            | Action::CommitChanges
            | Action::DiscardChanges
            | Action::EngageCommitInput
            | Action::PushToRemote
            | Action::PullFromRemote
            | Action::SearchFiles
            | Action::SearchNext => Some("Files pane"),
            Action::ExitCommitInput => Some("Commit input"),
            Action::FocusNext
            | Action::FocusPrev
            | Action::OpenPalette
            | Action::ToggleResizeMode
            | Action::ToggleSidebar
            | Action::ToggleGitPane
            | Action::RemoveGitPane
            | Action::ToggleHelp
            | Action::ForceRedraw
            | Action::Quit
            | Action::CloseOverlay => Some("Global"),
            Action::ResizeGrow | Action::ResizeShrink => Some("Resize mode"),
            Action::SearchToggle
            | Action::GoToPath
            | Action::ExitPathEditorOnProjectAdd
            | Action::OpenEntry
            | Action::AddCurrentDir
            | Action::OpenStartupCommandLogFile
            | Action::OpenStartupCommandLogFolder
            | Action::Confirm
            | Action::ToggleSelection
            | Action::ToggleMarked
            | Action::NewMacro
            | Action::DeleteMacro
            | Action::PullRequestsAttach
            | Action::PullRequestHideOrDetach
            | Action::PullRequestsToggleHidden
            | Action::PullRequestsToggleView
            | Action::PullRequestsToggleSort
            | Action::PullRequestMoveUp
            | Action::PullRequestMoveDown
            | Action::PullRequestMoveTop
            | Action::ClearTextField => Some("Overlays"),
        }
    }
}
