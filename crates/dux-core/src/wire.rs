//! Transport-agnostic command intake: `{command, args}` JSON becomes a `WireCommand`, is
//! rebuilt into `Command` and applied; the answer is a wire-safe `WireCommandOutcome`.

/// Stable keys for correlated status pairs (busy → final): both surfaces must use the
/// same string, so a final replaces the busy rather than opening a second slot. Keys
/// are per operation type, or per instance (with the entity id) when operations overlap.
pub mod status_keys {
    /// Config-reload failure key. Singleton: only one reload can run at a time.
    pub const CONFIG_RELOAD: &str = "config-reload";
    /// Worktree-list failure key. Parameterised by project id at call sites:
    /// `format!("{WORKTREE_LIST_PREFIX}:{project_id}")`.
    pub(crate) const WORKTREE_LIST_PREFIX: &str = "worktree-list";
    /// Push key prefix. Parameterised by worktree path at call sites:
    /// `format!("{PUSH_PREFIX}:{worktree_path}")`.
    pub(crate) const PUSH_PREFIX: &str = "push";

    /// Push operation key, parameterised by worktree path.
    pub fn push(worktree_path: &str) -> String {
        format!("{PUSH_PREFIX}:{worktree_path}")
    }
}

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::command::ConfigSetChange;
use crate::engine::{
    AgentLaunchFailedOutcome, AgentLaunchReadyView, BeginDeleteSessionOutcome, CloseTabOutcome,
    Command, Engine, EventReaction, FinishDeleteSessionOutcome, ProjectPersistenceView,
    StatusUpdate, WorktreeRemoval,
};
use crate::ids::{SessionIdRef, TabIdRef};
use crate::model::{Project, ProjectBranchStatus, ProviderKind};
use crate::prose::ProseSegment;
use crate::status_text::StatusText;
use crate::statusline::{QuietSurfaces, StatusScope, StatusTone};
use crate::worker::{
    CreateAgentRequest, NonDefaultBranchAction, ProjectPersistenceAction, PullTarget,
};

/// A command as received from a generic transport (e.g. the web WebSocket).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "command", content = "args", rename_all = "snake_case")]
pub enum WireCommand {
    /// Stage one file's changes in an agent's worktree.
    StageFile {
        /// The agent whose worktree holds the file.
        session_id: String,
        /// The file's path, relative to the worktree.
        path: String,
    },
    /// Unstage one file in an agent's worktree, keeping its working-tree changes.
    UnstageFile {
        /// The agent whose worktree holds the file.
        session_id: String,
        /// The file's path, relative to the worktree.
        path: String,
    },
    /// Discard a single file's working-tree changes: a tracked file is restored from HEAD and
    /// an untracked one deleted, from live git status; a staged file is refused.
    DiscardFile {
        /// The agent whose worktree holds the file.
        session_id: String,
        /// The file's path, relative to the worktree.
        path: String,
    },
    /// Commit the staged changes in an agent's worktree.
    CommitChanges {
        /// The agent whose worktree is committed.
        session_id: String,
        /// The commit message, as typed.
        message: String,
    },
    /// Push an agent's branch to its remote.
    Push {
        /// The agent whose branch is pushed.
        session_id: String,
    },
    /// Pull the remote's changes into an agent's worktree.
    Pull {
        /// The agent whose worktree is pulled.
        session_id: String,
    },
    /// Pull (refresh) a project's source checkout from remote: the project is resolved by id
    /// and `Command::Pull` runs with `PullTarget::Project`, unlike a session's worktree pull.
    PullProject {
        /// The project whose source checkout is pulled.
        project_id: String,
    },
    /// Turn startup auto-reopen on or off for one agent.
    ToggleAgentAutoReopen {
        /// The agent the setting belongs to.
        session_id: String,
        /// Whether dux brings the agent back at startup.
        enabled: bool,
    },
    /// Re-run the agent's project startup command in its worktree, off-thread under a keyed
    /// busy; refused when the session or project is unknown or the project has no command.
    RerunStartupCommand {
        /// The agent whose startup command runs again.
        session_id: String,
    },
    /// Close a companion, project or standalone terminal and end its shell.
    DeleteTerminal {
        /// The terminal to close.
        terminal_id: String,
        /// Whether a terminal already closing is force-stopped now.
        #[serde(default)]
        force: bool,
    },
    /// Close a row of project or standalone terminals, every tab of it, and end
    /// their shells.
    DeleteTerminalRow {
        /// The row to close.
        row_id: String,
        /// Whether the row's tabs already closing are force-stopped now.
        #[serde(default)]
        force: bool,
    },
    /// Delete an agent session, optionally removing its worktree and branch.
    DeleteSession {
        /// The agent to delete.
        session_id: String,
        /// Whether the agent's worktree is removed from disk too.
        delete_worktree: bool,
        /// The delete dialog's "also delete the branch" answer; absent means nobody was asked,
        /// so the provenance default applies. See
        /// [`crate::branch_history::BranchDeleteRequest::from_legacy`].
        #[serde(default)]
        delete_branch: Option<bool>,
        /// Both delete-dialog boxes' answers, each over the branches it pinned.
        /// Absent means the caller predates them and `delete_branch` speaks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branches: Option<crate::branch_history::BranchAnswersWire>,
        /// Whether a standalone agent's folder is deleted too; only a folder dux created can
        /// be, and absent leaves it to who made the folder: dux's goes, the user's stays.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delete_folder: Option<bool>,
    },
    /// Replace the global `[env]` table with these variables. The engine
    /// checks each variable the set adds or changes against the table it holds
    /// when it takes the command, before a configuration reload can defer the
    /// save and before its version is compared, and does not check them again
    /// when a deferred save runs; a variable sent back unchanged is not checked.
    PersistGlobalEnv {
        /// Every global environment variable, by name.
        env: BTreeMap<String, String>,
        /// The [`global_env_version`] this save was based on: a changed table
        /// refuses it with [`StaleSet::GlobalEnv`]; absent, the save replaces it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Set or clear a project's default provider.
    UpdateProjectProvider {
        /// The project the setting belongs to.
        project_id: String,
        /// The provider's name, or `None` to fall back to the global default.
        provider: Option<String>,
    },
    /// Set or clear a project's auto-reopen preference.
    UpdateProjectAutoReopen {
        /// The project the setting belongs to.
        project_id: String,
        /// Whether the project's agents come back at startup, or `None` to follow the global
        /// setting.
        auto_reopen_agents: Option<bool>,
    },
    /// Set or clear a project's startup command.
    UpdateProjectStartupCommand {
        /// The project the setting belongs to.
        project_id: String,
        /// The command run in each new worktree, or `None` to run nothing.
        startup_command: Option<String>,
    },
    /// Set or remove some of a project's environment variables, merged into the
    /// saved ones by the save itself so a concurrent change of another survives.
    ChangeProjectEnv {
        /// The project the variables belong to.
        project_id: String,
        /// Each variable changed, by name: its new value, or `None` to remove it.
        changes: BTreeMap<String, Option<String>>,
    },
    /// Re-read `config.toml` from disk and apply it. An empty struct variant, not a unit one,
    /// so it deserializes from both the bare command and one carrying an `args` object.
    ReloadConfig {},
    /// Overwrite `config.toml` from the current in-memory config. Empty struct
    /// variant for the same reason as [`WireCommand::ReloadConfig`].
    RecoverConfig {},
    /// Persist the Changes (git) pane's visibility (`ui.show_changes_pane`) so the choice
    /// sticks across restarts; the next `ViewModel` carries the new value.
    SetChangesPaneVisible {
        /// Whether the Changes pane is shown.
        visible: bool,
    },
    /// Persist the browser tab title (`config.server.title`) and favicon color
    /// (`config.server.favicon`); each is optional, an empty body is a no-op, and a bad favicon
    /// is rejected. The title is normalized, and an empty one resets it to "dux".
    SetInstanceIdentity {
        /// The browser tab title, or `None` to leave it unchanged.
        title: Option<String>,
        /// The favicon color name, or `None` to leave it unchanged.
        favicon: Option<String>,
    },
    /// Flip `defaults.enable_randomized_pet_name_by_default` and persist it; the server reads
    /// the current value, so two rapid clicks cancel out. A low-stakes preference, written lazily.
    ToggleRandomizedPetNameDefault {},
    /// Flip `ui.pr_banner_position` between "top" and "bottom" and persist it; a low-stakes
    /// preference, written lazily.
    TogglePrBannerPosition {},
    /// Set `ui.agent_sort` to an explicit mode and persist it, rejecting an unknown one; a drag
    /// reorder sets "manual". A low-stakes preference, written lazily.
    SetAgentSort {
        /// The sort mode's name.
        sort: String,
    },
    /// Flip `ui.github_integration` and persist it; the flag also starts or stops background
    /// PR sync and clears cached statuses. Written eagerly so a failed save is reported.
    ToggleGithubIntegration {},
    /// Ask `gh` again right now and write no config: the way out of a `gh` that failed for a
    /// reason since passed, without restarting dux and its agents.
    RecheckGithub {},
    /// Attach an already-resolved pull request to a session; the fields carry what `gh pr view`
    /// answered, and applying it is a synchronous mutation that mints no busy of its own.
    AttachPullRequest {
        /// The agent the pull request is attached to.
        session_id: String,
        /// The GitHub host the pull request lives on.
        host: String,
        /// The repository, as `owner/name`.
        owner_repo: String,
        /// The pull request's number.
        number: u64,
        /// The pull request's title.
        title: String,
        /// The pull request's state as `gh` reported it.
        state: String,
        /// The pull request's web address.
        url: String,
    },
    /// Detach one pull request the user attached. One dux also found stays,
    /// as found. Synchronous, and needs neither the integration nor `gh`.
    DetachPullRequest {
        /// The agent.
        session_id: String,
        /// Which of its pull requests.
        pr: crate::viewmodel::PrKeyView,
    },
    /// Put one found pull request out of sight. Synchronous.
    HidePullRequest {
        /// The agent.
        session_id: String,
        /// Which of its pull requests.
        pr: crate::viewmodel::PrKeyView,
    },
    /// Show a hidden pull request again, in the place it had. Synchronous.
    ShowPullRequest {
        /// The agent.
        session_id: String,
        /// Which of its pull requests.
        pr: crate::viewmodel::PrKeyView,
    },
    /// Order an agent's pull requests automatically or in the user's own
    /// order. Synchronous.
    SetPullRequestSort {
        /// The agent.
        session_id: String,
        /// The order.
        mode: PullRequestSort,
    },
    /// Move one shown pull request in the agent's order. Synchronous.
    MovePullRequest {
        /// The agent.
        session_id: String,
        /// Which of its pull requests.
        pr: crate::viewmodel::PrKeyView,
        /// Where to.
        to: PullRequestMove,
    },
    /// Put the agent's shown pull requests in the order a drag left them; it
    /// must name exactly the shown ones. Synchronous.
    ReorderPullRequests {
        /// The agent.
        session_id: String,
        /// Every shown pull request, in the order wanted.
        order: Vec<crate::viewmodel::PrKeyView>,
    },
    /// Ask GitHub about one agent's pull requests now instead of waiting for the
    /// background check; answered with a keyed busy whose final says how it ended.
    RefreshPullRequests {
        /// The agent.
        session_id: String,
    },
    /// Answer a worktree kept for the programs in it: stop exactly the named
    /// programs, then delete the worktree as the worktree manager does;
    /// answered with a keyed busy whose final says how it ended.
    StopProgramsAndDeleteWorktree {
        /// What the question's ask named.
        target: crate::folder_programs::StopProgramsTarget,
    },
    /// Answer a worktree kept for the programs in it by keeping it: nothing is
    /// stopped or deleted, and the status says so.
    KeepWorktreeWithPrograms {
        /// The question this answers, as its ask named it.
        asked: crate::folder_programs::QuestionId,
        /// The project the worktree belongs to.
        project_id: String,
        /// The worktree, as the question's ask named it.
        folder: String,
    },
    /// Flip `ui.copy_on_select` and persist it. A low-stakes preference, written lazily.
    ToggleCopyOnSelect {},
    /// Flip `ui.always_show_tab_strip` and persist it. A low-stakes preference, written lazily.
    ToggleAlwaysShowTabStrip {},
    /// Flip `ui.hide_finished_pull_requests` and persist it.
    ToggleHideFinishedPullRequests {},
    /// Flip `ui.tab_reaches_agent` and persist it; only the TUI acts on the value. A low-stakes
    /// preference, written lazily.
    ToggleTabReachesAgent {},
    /// Save `[server] tailscale` as `auto`, `yes` or `no`, refusing anything else. The config
    /// write only: moving the running listener is the serve layer's job.
    SetTailscaleMode {
        /// The mode's name: `auto`, `yes` or `no`.
        mode: String,
    },
    /// Set explicit `[ui]`/`[capabilities]` values in one request; the fields live on
    /// [`SettingsPatch`]. A newtype variant, so its struct flattens straight into `args`.
    SetSettings(SettingsPatch),
    /// Force-kill a running agent's PTY without deleting its session or worktree; it is marked
    /// detached and can reconnect. Unknown session is an error; a stopped one is a no-op.
    KillSessionPty {
        /// The agent whose processes are killed.
        session_id: String,
    },
    /// Detach an agent whole: ask every tab's provider to shut down and mark the session
    /// detached, keeping the row and worktree. It answers with a keyed busy; `force` (the Task
    /// Manager's panic button) ends the processes at once and answers with a plain final.
    DetachAgent {
        /// The agent to detach.
        session_id: String,
        /// Whether the processes end at once instead of being asked to shut down.
        #[serde(default)]
        force: bool,
    },
    /// Check the agent's branch out again at the path its working copy used to occupy, for a
    /// managed agent whose directory is gone; the same path is deliberate, since coding CLIs key
    /// history by it. Answers with a keyed busy; `restart_tabs` restarts tabs that cannot follow.
    RecreateWorkingCopy {
        /// The agent whose working copy is recreated.
        session_id: String,
        /// Whether the tabs that cannot follow the new folder are restarted after the checkout.
        #[serde(default)]
        restart_tabs: bool,
    },
    /// Register an existing git repository on the server as a project. `name`
    /// may be empty to derive the display name from the path's basename.
    AddProject {
        /// The repository's path on the server.
        path: String,
        /// The project's display name; empty derives it from the path.
        name: String,
        /// What the route already read from git for this command, so the
        /// engine thread does not; never sent by a client.
        #[serde(skip)]
        checked: Option<crate::route_checks::AddProjectChecked>,
    },
    /// Check the repo's default branch out first, then register it as a project. Only valid
    /// when `origin/HEAD` resolves to a known default that differs from the current branch;
    /// the `git switch` runs on a worker and answers with a busy.
    AddProjectCheckoutDefault {
        /// The repository's path on the server.
        path: String,
        /// The project's display name; empty derives it from the path.
        name: String,
        /// What the route already read from git for this command, so the
        /// engine thread does not; never sent by a client.
        #[serde(skip)]
        checked: Option<crate::route_checks::CheckoutDefaultChecked>,
    },
    /// Create an empty initial commit for an unborn repo, then register it as a project; per-repo
    /// serialization and a worker keep it from racing. A commit that landed meanwhile takes the
    /// plain add path.
    AddProjectCreateInitialCommit {
        /// The repository's path on the server.
        path: String,
        /// The project's display name; empty derives it from the path.
        name: String,
        /// What the route already read from git for this command, so the
        /// engine thread does not; never sent by a client.
        #[serde(skip)]
        checked: Option<crate::route_checks::InitialCommitChecked>,
    },
    /// Initialize a plain folder as a git repo, seed a starter `.gitignore`, create an initial
    /// commit, then register it as a project. Serialized per path like the initial-commit add.
    AddProjectInitRepo {
        /// The folder's path on the server.
        path: String,
        /// The project's display name; empty derives it from the path.
        name: String,
        /// The folder the web route checked off the engine thread, resolved.
        /// `None` checks here.
        #[serde(skip)]
        checked: Option<std::path::PathBuf>,
    },
    /// Clone `url` into `path` as a project, then start an agent there; `random_name` is the New
    /// agent dialog's checkbox. Cheap checks refuse at once, the rest runs on a worker under a busy.
    CloneProject {
        /// The address to clone from.
        url: String,
        /// The server path the clone is written to.
        path: String,
        /// The new agent's name; absent or blank picks one.
        #[serde(default)]
        agent_name: Option<String>,
        /// Whether the agent gets a random name.
        #[serde(default)]
        random_name: bool,
        /// Create the agent from this pull request instead of a plain one:
        /// the engine builds the clone address itself and `url` is ignored.
        #[serde(default)]
        pull_request: Option<crate::pr_reference::PullRequestCloneTarget>,
        /// With `pull_request`: `path` already holds a checkout of the
        /// repository, so add that folder as the project instead of cloning.
        #[serde(default)]
        add_existing: bool,
        /// With `pull_request`: the agreement to a review copy the user gave
        /// before the clone or the add, after being shown the warning.
        #[serde(default)]
        review_copy: crate::clone_project::UpfrontReviewCopy,
    },
    /// Remove a project from the workspace by id (does not touch its checkout).
    RemoveProject {
        /// The project to remove.
        project_id: String,
    },
    /// Delete a project by id and remove its agents' worktrees from disk, the destructive
    /// counterpart to `RemoveProject`. Guarded and sequenced by `Command::DeleteProject`.
    DeleteProject {
        /// The project to delete.
        project_id: String,
    },
    /// Create a new agent in a project. `name` may be empty to auto-generate a
    /// branch name; a non-empty name becomes the custom branch/agent name.
    CreateAgent {
        /// The project the agent is created in.
        project_id: String,
        /// The agent and branch name; empty generates one.
        name: String,
        /// Per-agent override for copying the project checkout's uncommitted changes into the
        /// new worktree; `None` falls back to `defaults.copy_uncommitted_changes_by_default`.
        #[serde(default)]
        copy_uncommitted_changes: Option<bool>,
        /// Whether the client confirmed attaching to an existing branch of the same name. False
        /// or absent runs the preflight and refuses with an existing-branch signal so the client
        /// can confirm; true adopts that branch's history.
        #[serde(default)]
        use_existing_branch: bool,
        /// The name the route already found free in git, so the engine does not ask again;
        /// never sent by a client.
        #[serde(skip)]
        name_checked: Option<String>,
    },
    /// Create a standalone agent: run a provider in a folder the user already has, with no
    /// project, branch or worktree. Its own command rather than an optional project id.
    CreateStandaloneAgent {
        /// The folder to run in, an absolute path on the server's filesystem; it need not be a
        /// repository.
        folder: String,
        /// The agent's display name. May be empty, in which case a sanitized form of the folder's
        /// own name is used; folder names may contain characters a branch name cannot, so the
        /// branch validator does not apply here.
        #[serde(default)]
        name: String,
        /// Which provider to launch; `None` uses the global default. Retargetable afterward.
        #[serde(default)]
        provider: Option<String>,
    },
    /// Create a standalone agent in a new folder dux creates, named after it, under
    /// `[defaults] standalone_agents_directory`; an existing folder is refused.
    CreateStandaloneAgentInNewFolder {
        /// The agent's name, which also names its folder. Required, and held
        /// to the agent-name rules.
        name: String,
        /// Which provider to launch. `None` uses the global default.
        #[serde(default)]
        provider: Option<String>,
    },
    /// Fork an existing agent session into a fresh worktree branched from the source session's
    /// branch; `name` follows the same rules as `CreateAgent`. Builds a `CreateAgentRequest::ForkSession`.
    ForkSession {
        /// The agent to fork.
        session_id: String,
        /// The new agent and branch name; empty generates one.
        name: String,
    },
    /// Rename an agent; an empty title clears the custom name, so the row shows the branch or
    /// folder name. A non-empty title is held to the agent-name rules, and `rename_branch` also
    /// renames the git branch on a worker.
    RenameSession {
        /// The agent to rename.
        session_id: String,
        /// The new display name; empty clears it.
        title: String,
        /// Whether the git branch is renamed to the title as well.
        #[serde(default)]
        rename_branch: bool,
    },
    /// Reconnect an agent's provider; `force` starts a fresh session with no resume args and
    /// first tears down any running provider, while the normal path resumes when it can.
    ReconnectSession {
        /// The agent whose provider is relaunched.
        session_id: String,
        /// Whether a fresh conversation starts, tearing down any running provider first.
        force: bool,
    },
    /// Persist a global custom order for every agent; `session_ids` must list exactly the full
    /// set, in the desired order, and the engine validates strictly.
    ReorderAgents {
        /// Every agent, in the new order.
        session_ids: Vec<String>,
    },
    /// Persist a custom display order for the workspace's projects.
    /// `project_ids` must list exactly the known projects.
    ReorderProjects {
        /// Every project, in the new order.
        project_ids: Vec<String>,
        /// The project ids the caller read; when present and no longer the
        /// current order, the reorder is refused with [`StaleOrder`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_project_ids: Option<Vec<String>>,
    },
    /// Persist a global runtime order for every companion terminal, whatever its owner;
    /// `terminal_ids` must list exactly the current set. Runtime-only, so it resets on restart.
    ReorderTerminals {
        /// Every terminal, in the new order.
        terminal_ids: Vec<String>,
    },
    /// Put a project or standalone terminal's row right after an agent in the agents list's
    /// manual order, or first when `after_agent` is absent. Runtime-only, like the terminal.
    PlaceTerminalInList {
        /// The terminal whose row moves.
        terminal_id: String,
        /// The agent its row sits right after; absent for the top.
        #[serde(default)]
        after_agent: Option<String>,
    },
    /// Place a row in the sidebar in one step: the agents' order, the terminal
    /// order, the project and standalone rows' places and the sort, all at once.
    /// Refused as a whole with [`StaleOrder`] when any list changed since the
    /// caller read it.
    ApplySidebarOrder {
        /// The whole order, and the order it was computed from.
        order: SidebarOrder,
    },
    /// Put one terminal row's tabs in a new order; `terminal_ids` must list exactly the row's
    /// tabs, the first naming the row. Runtime-only, like the terminals.
    ReorderTerminalRowTabs {
        /// The row whose tabs move.
        row_id: String,
        /// Every tab of the row, in the new order.
        terminal_ids: Vec<String>,
    },
    /// Persist a new left-to-right order for one agent's provider tabs, the slot tab included;
    /// `tab_ids` must list exactly the agent's tabs. Persisted, so the order survives a restart.
    ReorderAgentTabs {
        /// The agent whose strip reorders.
        session_id: String,
        /// Every tab of the agent, in the new order.
        tab_ids: Vec<String>,
        /// The tab ids the caller read; when present and no longer the current
        /// strip, the reorder is refused with [`StaleOrder`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_tab_ids: Option<Vec<String>>,
    },
    /// Swap which CLI a session uses, validated against the configured provider list. It does
    /// not relaunch a running agent: the new provider applies on the next launch, and the current
    /// one stays pinned so labels remain truthful until a reconnect.
    ChangeAgentProvider {
        /// The agent whose provider changes.
        session_id: String,
        /// The provider's name.
        provider: String,
    },
    /// Close an extra tab: tear down its PTY and delete its row, unrecoverable. The session-slot
    /// tab is never closed here; a Main close is a detach through `KillSessionPty`.
    CloseAgentTab {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab to close.
        tab_id: String,
        /// Whether a tab already closing has its program force-stopped now.
        #[serde(default)]
        force: bool,
    },
    /// Stop one tab's provider process and keep the tab dormant; the agent
    /// detaches only with its last running tab. A tab not running is a no-op.
    StopAgentTab {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab to stop.
        tab_id: String,
    },
    /// Clear a stopped tab's conversation and start a new one in it.
    StartNewConversation {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab.
        tab_id: String,
        /// The rows and columns the CLI starts at: the terminal UI's pane, or
        /// `(24, 80)` for the browser, which sizes it when it subscribes.
        pty_size: (u16, u16),
    },
    /// Retarget one tab's provider, effective on its next launch, validated server-side. The
    /// session-slot tab delegates to the session-level change; an extra tab updates alone.
    ChangeAgentTabProvider {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab whose provider changes.
        tab_id: String,
        /// The provider's name.
        provider: String,
    },
    /// Make one tab the agent's first: the one that starts and resumes it, whose provider
    /// becomes the agent's. Only the pin moves; asking for the tab already first changes nothing.
    MakeAgentTabFirst {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab to make first.
        tab_id: String,
    },
    /// Remember the last focused tab so returning to the agent restores it; an absent or
    /// foreign tab clears the memory. Dispatched with no toast, as a fire-and-forget write.
    SetLastFocusedTab {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab to remember, or `None` to clear the memory.
        tab_id: Option<String>,
    },
    /// Switch a project's source checkout back to its default branch, through the same
    /// inspection and outcomes as the TUI. The web confirms first because the checkout moves HEAD.
    CheckoutProjectDefaultBranch {
        /// The project whose source checkout switches.
        project_id: String,
    },
    /// Switch a project's source checkout to `branch` and make it the base new worktrees branch
    /// from; a branch only origin has is created locally, tracking it. Checks run in the worker.
    ChangeProjectBaseBranch {
        /// The project whose source checkout switches.
        project_id: String,
        /// The branch to switch to and branch new worktrees from.
        branch: String,
    },
    /// Adopt an orphaned managed worktree as a new agent, with `name` as a display name since
    /// the branch already exists. The path is never trusted: the wire layer re-runs the
    /// classification and rejects anything not currently adoptable.
    CreateAgentFromWorktree {
        /// The project the worktree belongs to.
        project_id: String,
        /// The worktree's canonical path, as the listing returned it.
        worktree_path: String,
        /// The new agent's display name.
        name: String,
        /// What the route already read from git for this command, so the
        /// engine thread does not; never sent by a client.
        #[serde(skip)]
        checked: Option<crate::route_checks::AdoptChecked>,
    },
    /// Create an agent checked out on a GitHub PR's head branch; `pr` is the user-typed
    /// reference, parsed server-side, and `name` falls back to the head branch. The lookup runs
    /// `gh` on a worker and returns a busy, unlike the TUI's name prompt.
    CreateAgentFromPr {
        /// The project the agent is created in.
        project_id: String,
        /// The pull request reference as the user typed it.
        pr: String,
        /// The agent and branch name; empty uses the pull request's head branch.
        name: String,
        /// The user agreed to a review copy of the pull request, in case the branch cannot be
        /// used as it is; without it such a create is refused and nothing is made.
        #[serde(default)]
        review_copy: bool,
        /// Which warning the agreement answers, as the refusal sent it; absent from a caller
        /// that never saw one (the command line), whose agreement then covers any copy.
        #[serde(default)]
        review_copy_warned: Option<String>,
        /// The caller agrees with a flag rather than a box (the command line),
        /// so a refusal names the flag.
        #[serde(default)]
        review_copy_by_flag: bool,
        /// An id the client gives this create, echoed on the question a
        /// refusal puts so the client can tell which create it answers.
        #[serde(default)]
        ask_id: Option<String>,
    },
    /// Replace the whole `[macros]` config in order. Empty or duplicate names, empty text and
    /// unknown surfaces are rejected server-side; the engine's writer preserves file comments.
    UpdateMacros {
        /// Every macro, in order.
        entries: Vec<WireMacroEntry>,
        /// The [`macros_version`] this save was based on: a changed list refuses
        /// it with [`StaleSet::Macros`]; absent, the save replaces it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Add the macro `name`, or replace it in place, keeping every other
    /// macro and the list's order. Validated as a whole-list save is.
    SetMacro {
        /// The macro's name.
        name: String,
        /// The text the macro types.
        text: String,
        /// Where the macro may run: `agent`, `terminal` or `both`.
        surface: String,
    },
    /// Remove the macro `name`; an unknown name is an error.
    RemoveMacro {
        /// The macro's name.
        name: String,
    },
    /// Set one global environment variable, keeping the rest of `[env]`; the
    /// value never appears in any status.
    SetGlobalEnvVar {
        /// The variable's name.
        name: String,
        /// The variable's value.
        value: String,
    },
    /// Remove one global environment variable; an unknown name is an error.
    RemoveGlobalEnvVar {
        /// The variable's name.
        name: String,
    },
    /// Replace the whole `[providers.*]` table (adds, edits, renames,
    /// deletions) and optionally `[defaults] provider` in one validated save.
    SaveProviders {
        /// The full desired provider list, in order.
        providers: Vec<WireProviderEntry>,
        /// Optional new global default provider; required when deleting the
        /// current default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_provider: Option<String>,
        /// The [`providers_version`] this save started from; a stale version is
        /// refused with [`StaleSet::Providers`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// Point the changed-files watch at a session's worktree; a null or absent id clears it. The
    /// web sends this on every selection, since a browser otherwise has no engine selection.
    WatchChangedFiles {
        /// The agent whose worktree is watched, or `None` to clear the watch.
        #[serde(default)]
        session_id: Option<String>,
    },
}

/// Clamp a settings-patch number to `[0, max]`, leaving `0` alone: several fields give it a
/// distinct "disable" meaning rather than treating it as the bottom of a range.
fn clamp_nonzero<T: PartialOrd + Copy>(value: T, max: T) -> T {
    if value > max { max } else { value }
}

/// The present/absent fields for [`WireCommand::SetSettings`], the settings path's single
/// field list. An absent field is untouched and an all-absent patch is a no-op; numbers are
/// clamped and the enum-like strings reject an unknown value. Written eagerly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct SettingsPatch {
    /// `ui.copy_on_select`: whether selecting text in the web terminal copies it.
    pub copy_on_select: Option<bool>,
    /// `ui.drag_selects_text`: whether a plain mouse drag in the web terminal selects text while
    /// the program in it uses the mouse.
    pub drag_selects_text: Option<bool>,
    /// `ui.compose_bar`: when the web's touch terminal shows the compose bar, one of `"auto"`,
    /// `"always"` or `"never"`; an unknown value rejects the whole command.
    pub compose_bar: Option<String>,
    /// `ui.mobile_accessory_bar`: whether the web mobile terminal shows the accessory key bar.
    pub mobile_accessory_bar: Option<bool>,
    /// `ui.upload_write_gitignore`: whether the agent upload directory keeps a self-ignoring
    /// `.gitignore`. Its path companion is deliberately absent, as the web has no directory picker.
    pub upload_write_gitignore: Option<bool>,
    /// `ui.upload_pasted_text_chars`: how many characters a pasted text may run before the web
    /// saves it as a file. Out-of-range values are clamped, as `load_config` does for the file.
    pub upload_pasted_text_chars: Option<usize>,
    /// `ui.auto_reopen_agents`: the global startup auto-reopen switch, read at the next startup.
    pub auto_reopen_agents: Option<bool>,
    /// `ui.show_changes_pane`: whether the Changes pane is shown.
    pub show_changes_pane: Option<bool>,
    /// `ui.web_notifications`: whether an agent's notification sequences become browser
    /// notifications.
    pub web_notifications: Option<bool>,
    /// `ui.always_show_tab_strip`: whether the agent tab strip shows with a single tab.
    pub always_show_tab_strip: Option<bool>,
    /// `ui.hide_finished_pull_requests`: whether finished pull requests step
    /// aside while their agent shows a live one.
    pub hide_finished_pull_requests: Option<bool>,
    /// `ui.tab_reaches_agent`: whether the TUI's center pane hands Tab and Shift-Tab to the
    /// agent. A plain field write the TUI reads live; nothing in the web reads it.
    pub tab_reaches_agent: Option<bool>,
    /// `ui.extended_keys`: whether the TUI asks its host terminal for extended keys, one of
    /// `"auto"`, `"on"` or `"off"`; an unknown value rejects the whole command.
    pub extended_keys: Option<String>,
    /// `ui.nerd_font_icons`: whether the TUI draws its icons from a Nerd Font.
    pub nerd_font_icons: Option<bool>,
    /// `ui.status_clear_seconds`: the base window a status stays up for; 0 disables auto-clear.
    pub status_clear_seconds: Option<u16>,
    /// `ui.attention_grace_seconds`: how long attention indicators stay after dux regains your
    /// attention; 0 clears them at once.
    pub attention_grace_seconds: Option<u64>,
    /// `ui.hint_toast_limit`: how many times in all the web shows each hint toast; 0 never.
    pub hint_toast_limit: Option<u32>,
    /// `ui.attention_indicator`: whether an agent asking for attention is marked on either surface.
    pub attention_indicator: Option<bool>,
    /// `ui.attention_on_bell`: whether a plain terminal bell counts as an attention request.
    pub attention_on_bell: Option<bool>,
    /// `ui.pr_banner_position`: `top` or `bottom`.
    pub pr_banner_position: Option<String>,
    /// `ui.hyperlinks`: whether OSC 8 hyperlinks in a terminal are clickable.
    pub hyperlinks: Option<bool>,
    /// `defaults.enable_randomized_pet_name_by_default`: a plain field write, so it rides the
    /// generic settings path; `ui.github_integration` needs its own endpoint because it has effects.
    pub enable_randomized_pet_name_by_default: Option<bool>,
    /// `defaults.provider`: the global default provider for new agents, distinct from a project's
    /// own override. Validated against the configured provider list; an unknown name rejects the
    /// whole patch.
    pub default_provider: Option<String>,
    /// `ui.disable_automated_welcome_screen`: suppresses the automatic first-run welcome screen,
    /// but not the app menu's on-demand entry.
    pub disable_automated_welcome_screen: Option<bool>,
    /// `ui.disable_release_notes`: suppresses the automatic what's-new screen after a version
    /// change, but not the menu's on-demand entry.
    pub disable_release_notes: Option<bool>,
    /// `ui.terminal_font_family`: a font installed on the viewing device, ahead of the bundled
    /// stack. Sanitized rather than rejected; empty means the bundled stack only.
    pub terminal_font_family: Option<String>,
    /// `ui.terminal_font_size`: the web terminal's font size in pixels. Normalized to the default
    /// when out of range, not clamped to the nearer bound.
    pub terminal_font_size: Option<u16>,
    /// Presentation only, not a settings field: when true and the patch changes only the
    /// accessory bar, no info status is raised, since the bar visibly moving is the feedback.
    #[serde(default)]
    pub quiet: bool,
}

impl SettingsPatch {
    /// True when the client sent at least one settings field; a whole-struct compare, so a new
    /// field cannot make this check stale.
    pub(crate) fn any_present(&self) -> bool {
        // `quiet` is a presentation flag, not a settings field: neutralize it in the compare,
        // so a patch carrying only `quiet` still reads as empty (nothing to write).
        *self
            != Self {
                quiet: self.quiet,
                ..Self::default()
            }
    }

    /// True when the patch carries the accessory-bar field and no other settings field; a
    /// whole-struct compare, mirroring [`Self::any_present`].
    pub(crate) fn is_accessory_bar_only(&self) -> bool {
        self.mobile_accessory_bar.is_some()
            && *self
                == Self {
                    mobile_accessory_bar: self.mobile_accessory_bar,
                    quiet: self.quiet,
                    ..Self::default()
                }
    }
}

/// How an agent's pull requests are ordered, as a change names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestSort {
    /// Open, draft, merged, closed; newest first.
    #[serde(alias = "auto")]
    Automatic,
    /// The user's own order.
    Manual,
}

impl From<PullRequestSort> for crate::pr_list::PrSortMode {
    fn from(sort: PullRequestSort) -> Self {
        match sort {
            PullRequestSort::Automatic => Self::Automatic,
            PullRequestSort::Manual => Self::Manual,
        }
    }
}

/// Where a move puts a pull request: `"top"`, `"up"`, `"down"`, or a
/// position counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum PullRequestMove {
    /// One of the named places.
    Named(PullRequestMoveNamed),
    /// A place in the shown list, counted from 1.
    Position(usize),
}

/// The named places a move can go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestMoveNamed {
    /// First.
    Top,
    /// One place earlier.
    Up,
    /// One place later.
    Down,
}

impl From<PullRequestMove> for crate::pr_list::MoveTo {
    fn from(to: PullRequestMove) -> Self {
        match to {
            PullRequestMove::Named(PullRequestMoveNamed::Top) => Self::Top,
            PullRequestMove::Named(PullRequestMoveNamed::Up) => Self::Up,
            PullRequestMove::Named(PullRequestMoveNamed::Down) => Self::Down,
            PullRequestMove::Position(n) => Self::Position(n),
        }
    }
}

impl WireCommand {
    /// True for the commands that save config-static state, so the web fires `config.changed`
    /// after one succeeds. `ReloadConfig` is excluded because its reload path already signals.
    pub fn mutates_config_static(&self) -> bool {
        // An empty-body `SetInstanceIdentity` never touches config, so no fan-out.
        if let WireCommand::SetInstanceIdentity { title, favicon } = self {
            return title.is_some() || favicon.is_some();
        }
        // An empty-patch `SetSettings` (every field absent) never touches
        // config, mirroring the `SetInstanceIdentity` empty-body no-op above.
        if let WireCommand::SetSettings(patch) = self {
            return patch.any_present();
        }
        matches!(
            self,
            WireCommand::UpdateMacros { .. }
                | WireCommand::SetMacro { .. }
                | WireCommand::RemoveMacro { .. }
                | WireCommand::PersistGlobalEnv { .. }
                | WireCommand::SetGlobalEnvVar { .. }
                | WireCommand::RemoveGlobalEnvVar { .. }
                | WireCommand::SaveProviders { .. }
                | WireCommand::SetChangesPaneVisible { .. }
                | WireCommand::ToggleRandomizedPetNameDefault {}
                | WireCommand::TogglePrBannerPosition {}
                | WireCommand::SetAgentSort { .. }
                | WireCommand::ApplySidebarOrder { .. }
                | WireCommand::ToggleCopyOnSelect {}
                | WireCommand::ToggleGithubIntegration {}
                | WireCommand::ToggleAlwaysShowTabStrip {}
                | WireCommand::ToggleHideFinishedPullRequests {}
                | WireCommand::ToggleTabReachesAgent {}
                | WireCommand::SetTailscaleMode { .. }
        )
    }
}

/// The version of a macro list a client read, carried back on its whole-list
/// save: a digest of content and order, so any edit, a reorder included, moves it.
pub fn macros_version(macros: &crate::config::MacrosConfig) -> String {
    let entries: Vec<(&String, &str, &crate::config::MacroSurface)> = macros
        .entries
        .iter()
        .map(|(name, entry)| (name, entry.text.as_str(), &entry.surface))
        .collect();
    content_version(&entries)
}

/// [`macros_version`] for the global `[env]` table.
pub fn global_env_version(env: &BTreeMap<String, String>) -> String {
    content_version(env)
}

/// Content hash of the configured providers (in config order) and the effective
/// global default provider, sent back on `PUT /api/v1/providers`.
pub fn providers_version(config: &crate::config::Config) -> String {
    let entries: Vec<(&str, crate::viewmodel::ProviderSettingsView)> = config
        .providers
        .commands
        .iter()
        .map(|(name, cfg)| {
            (
                name.as_str(),
                crate::viewmodel::ProviderSettingsView::from_config(cfg),
            )
        })
        .collect();
    let default = config.default_provider();
    content_version(&(
        default.as_str(),
        config.missing_default_provider.as_deref(),
        entries,
    ))
}

fn content_version(value: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    crate::text::hex_lower(&Sha256::digest(&bytes)[..8])
}

/// A whole-set save refused because the set changed after the client read it.
/// Nothing was written; the client reads the set again and redoes its edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StaleSet {
    Macros,
    GlobalEnv,
    Providers,
}

impl std::fmt::Display for StaleSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self {
            Self::Macros => "The macro list",
            Self::GlobalEnv => "The global environment",
            Self::Providers => "The provider list",
        };
        write!(
            f,
            "{what} changed after this dialog read it, so nothing was saved. \
             Reload to see the change, then make your edit again."
        )
    }
}

impl std::error::Error for StaleSet {}

/// A change refused because another change is in the way: nothing was written,
/// and the same change can succeed shortly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyRefusal(pub String);

impl std::fmt::Display for BusyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BusyRefusal {}

/// Persistence (config file or SQLite) failure surfaced as HTTP 500 instead of 400.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistenceError(pub String);

impl std::fmt::Display for PersistenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PersistenceError {}

/// A change that failed after part of it was saved: its sentence, and the
/// record, already ended as partly applied, that a program reads it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartlySaved {
    /// What was saved, what was not, and what the person can do next.
    pub message: String,
    /// The id of the change's operation record.
    pub record: String,
}

impl std::fmt::Display for PartlySaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PartlySaved {}

/// The refusal of an agent sort mode dux does not know, naming the ones it does.
fn unknown_agent_sort(sort: &str) -> crate::status_text::StatusText {
    let known: Vec<&str> = crate::config_effective::AGENT_SORTS
        .iter()
        .map(|(name, _)| *name)
        .collect();
    crate::status_text![
        "Unknown agent sort ",
        q(sort),
        format!(". Expected one of: {}.", known.join(", "))
    ]
}

/// A move refused because the list changed after the command read it. Nothing
/// was applied; the command reads the list again and retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaleOrder;

impl std::fmt::Display for StaleOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "The list changed after this command read it, so nothing was moved. \
             Run the command again to place the row from the new order.",
        )
    }
}

impl std::error::Error for StaleOrder {}

/// One project or standalone terminal row placed right after an agent in the
/// sidebar's hand-placed order, or first when `after_agent` is absent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SidebarPlacement {
    /// The terminal whose row moves.
    pub terminal_id: String,
    /// The agent its row sits right after; absent for the top.
    #[serde(default)]
    pub after_agent: Option<String>,
}

/// The whole sidebar order one move wants, beside the order it was computed
/// from. Every list must match what the engine holds, or the move is refused
/// as stale and nothing changes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SidebarOrder {
    /// Every live agent id, in the order the command read.
    pub expected_session_ids: Vec<String>,
    /// Every terminal id, in the manual order the command read.
    pub expected_terminal_ids: Vec<String>,
    /// The sort mode in force when the command read the list.
    pub expected_sort: String,
    /// Every agent id, in the new stored order.
    pub session_ids: Vec<String>,
    /// Every terminal id, in the new manual order.
    pub terminal_ids: Vec<String>,
    /// The project and standalone terminal rows whose place moves.
    #[serde(default)]
    pub placements: Vec<SidebarPlacement>,
    /// The sort mode to leave in force.
    pub sort: String,
}

/// Settings for one provider in a [`WireCommand::SaveProviders`] payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct WireProviderSettings {
    /// Program dux runs for this provider.
    pub command: String,
    /// Arguments passed on every interactive launch.
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra arguments appended when resuming a previous conversation.
    #[serde(default)]
    pub resume_args: Vec<String>,
    /// Milliseconds a resumed launch may show no output before retrying fresh (`0` disables).
    #[serde(default)]
    pub resume_wait_timeout_ms: u64,
    /// Install hint shown when the command is missing from PATH.
    #[serde(default)]
    pub install_hint: Option<String>,
    /// Scroll forwarding: `true` always, `false` decides from what the program does.
    #[serde(default)]
    pub forward_scroll: crate::config::ScrollForwarding,
    /// Web file-drop path format (`bare`, `single_quoted`, `double_quoted`, `backslash_escaped`).
    #[serde(default)]
    pub web_dragdrop_paste: Option<String>,
    /// The known CLI a wrapper runs; `None` or empty lets the command's name decide.
    #[serde(default)]
    pub cli: Option<String>,
    /// Whether each tab of a known CLI keeps its own conversation; true when absent.
    #[serde(default = "crate::config::default_true")]
    pub track_conversations: bool,
    /// Whether dux shows the status the CLI reports for each tab; true when absent.
    #[serde(default = "crate::config::default_true")]
    pub track_status: bool,
    /// Codex only: whether dux passes its conversation hook; true when absent.
    #[serde(default = "crate::config::default_true")]
    pub approval_hook: bool,
}

impl Default for WireProviderSettings {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            resume_args: Vec::new(),
            resume_wait_timeout_ms: 0,
            install_hint: None,
            forward_scroll: crate::config::ScrollForwarding::Auto,
            web_dragdrop_paste: None,
            cli: None,
            track_conversations: true,
            track_status: true,
            approval_hook: true,
        }
    }
}

/// One provider entry in a [`WireCommand::SaveProviders`] payload.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct WireProviderEntry {
    /// Target provider name after the save.
    pub name: String,
    /// Previous name when renaming a user-defined provider in this save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    /// A provider added in this save. It never continues a configured provider of the same
    /// name: that one is removed, and what used it moves as for any removal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_new: bool,
    /// Provider settings.
    pub settings: WireProviderSettings,
}

/// A single macro in a [`WireCommand::UpdateMacros`] payload. `surface` is the canonical
/// lowercase string ("agent" | "terminal" | "both"), matching the `MacroSurface` serde casing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct WireMacroEntry {
    /// The macro's name.
    pub name: String,
    /// The text the macro types.
    pub text: String,
    /// Where the macro may run.
    pub surface: String,
}

/// A status-line update in wire-safe form. It also deserializes, so a peer's JSON without a
/// `scope` field round-trips to [`StatusScope::All`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireStatus {
    /// "info" | "busy" | "warning" | "error"
    pub tone: String,
    /// The sentence shown to the user.
    pub message: String,
    /// The parts `message` was built from, so a toast draws each name as a chip. Absent for a
    /// plain sentence, which an older peer always sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<ProseSegment>>,
    /// The question this status puts to the user, when it is one, so the browser can offer the
    /// answer where the user is instead of toasting a sentence. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<crate::status_text::StatusAsk>,
    /// `None` = an unkeyed transient (anonymous slot). `Some` = a keyed op whose
    /// later success/error/clear carries the same key so the surfaces correlate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Delivery audience for per-connection status filtering; absent from the wire it defaults to
    /// [`StatusScope::All`], so older peers and the TUI stay unaffected.
    #[serde(default)]
    pub scope: StatusScope,
    /// Whether the client must keep this toast until the user dismisses it instead of retiring it
    /// on the usual timer; absent means false. See [`crate::statusline::KeyedWireStatus::sticky`].
    #[serde(default)]
    pub sticky: bool,
    /// Presentation only: which surfaces withhold this status. It still rides back to the
    /// caller, so an API client keeps the sentence. Only an INFO may be withheld, and only when
    /// the outcome is unmistakable on screen; warnings, errors and spinners stay loud.
    #[serde(
        default,
        rename = "quiet",
        with = "quiet_web_wire",
        skip_serializing_if = "QuietSurfaces::shows_on_web"
    )]
    pub quiet_on: QuietSurfaces,
    /// See [`StatusText::uncut`]: what an operation record keeps in place of
    /// the shown sentence. It stays in this process.
    #[serde(skip)]
    pub uncut: Option<Box<crate::prose::Prose>>,
}

/// The wire projection of [`QuietSurfaces`]: the web half alone, as the `quiet` boolean the
/// browser reads. The terminal half never crosses this wire.
mod quiet_web_wire {
    use super::QuietSurfaces;
    use serde::{Deserialize, Deserializer, Serializer};

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde's serialize_with hands the function a reference to the field"
    )]
    pub(super) fn serialize<S: Serializer>(value: &QuietSurfaces, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bool(value.web)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<QuietSurfaces, D::Error> {
        Ok(QuietSurfaces {
            web: bool::deserialize(d)?,
            tui: false,
        })
    }
}

/// The one status a pull-request change answers with.
fn pull_request_change_answer(
    update: &crate::engine::StatusUpdate,
    not_made: Option<NotMade>,
) -> WireDispatch {
    WireDispatch::handled(WireCommandOutcome {
        not_made,
        ..WireCommandOutcome::with_status(WireStatus::from_update(update))
    })
}

fn quiet_web_when(status: WireStatus, web: WebScreen) -> WireStatus {
    match web {
        WebScreen::ShowsTheOutcome => status.quiet_web(),
        WebScreen::LacksTheOutcome => status,
    }
}

/// Whether the web already shows what a status reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebScreen {
    /// The outcome is on screen there, so a toast would only repeat it.
    ShowsTheOutcome,
    /// Nothing on screen shows it, so the toast is the only place it is said.
    LacksTheOutcome,
}

/// Whether the changes pane is to be shown or hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneVisibility {
    /// On screen.
    Shown,
    /// Off screen.
    Hidden,
}

/// What a new agent's create does when a branch with its name already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExistingBranch {
    /// Attach to that branch's history.
    Attach,
    /// Refuse, so the user can confirm attaching or pick another name.
    Refuse,
}

impl WireStatus {
    /// Construct a wire status directly (for non-reaction sources like PTY-exit notices).
    pub fn new(tone: impl Into<String>, message: impl Into<StatusText>) -> Self {
        let message = message.into();
        let ask = message.ask().cloned();
        let uncut = message.uncut().cloned().map(Box::new);
        let (message, segments) = message.into_parts();
        Self {
            tone: tone.into(),
            message,
            segments,
            ask,
            key: None,
            scope: StatusScope::All,
            sticky: false,
            quiet_on: QuietSurfaces::LOUD,
            uncut,
        }
    }

    /// Construct a keyed wire status so producers can correlate updates.
    pub fn keyed(
        key: impl Into<String>,
        tone: impl Into<String>,
        message: impl Into<StatusText>,
    ) -> Self {
        Self::new(tone, message).with_key(key)
    }

    /// What an operation record keeps of this status: the sentence with the
    /// command output it cut kept whole, else the sentence shown.
    pub fn for_record(&self) -> (String, Option<Vec<ProseSegment>>) {
        match &self.uncut {
            Some(uncut) => (uncut.plain(), Some(uncut.segments().to_vec())),
            None => (self.message.clone(), self.segments.clone()),
        }
    }

    /// Builder marking a status as one that waits for the user. See
    /// [`crate::statusline::KeyedWireStatus::sticky`] for when to use it.
    #[must_use]
    pub fn sticky(mut self) -> Self {
        self.sticky = true;
        self
    }

    /// Builder that keeps this status as the command's answer while raising no notification
    /// for it on the web. See [`WireStatus::quiet_on`] for when that is right.
    #[must_use]
    pub fn quiet_web(mut self) -> Self {
        self.quiet_on.web = true;
        self
    }

    /// Builder that attaches a correlation key to an existing status.
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Builder that sets the delivery [`StatusScope`] on an existing status.
    #[must_use]
    pub fn with_scope(mut self, scope: StatusScope) -> Self {
        self.scope = scope;
        self
    }

    /// The engine status this carries, for a deferred command whose own
    /// reaction says nothing and whose keyed final is what the surfaces show.
    pub fn into_update(self) -> StatusUpdate {
        StatusUpdate {
            tone: crate::statusline::StatusTone::from_wire(&self.tone),
            message: self.message,
            segments: self.segments,
            ask: self.ask,
            key: self.key,
            scope: self.scope,
            sticky: self.sticky,
            quiet_on: self.quiet_on,
            uncut: self.uncut,
        }
    }

    /// Carry an engine status onto the wire unchanged, key, scope and all, for a web-side
    /// producer whose sentence is authored in `dux-core` so both surfaces read the same words.
    pub fn from_update(update: &StatusUpdate) -> Self {
        Self {
            tone: update.tone.as_wire().to_string(),
            message: update.message.clone(),
            segments: update.segments.clone(),
            ask: update.ask.clone(),
            key: update.key.clone(),
            scope: update.scope.clone(),
            sticky: update.sticky,
            // Carried rather than reset: an engine status both surfaces render
            // makes its own per-surface decision, and this is the web half of it.
            quiet_on: update.quiet_on,
            uncut: update.uncut.clone(),
        }
    }
}

/// What one dispatch group did with a command: answered it, or handed it back
/// untouched for the next group (or the shared tail) to answer.
enum WireDispatch {
    /// Boxed: an outcome is several times the size of a command.
    Handled(Box<WireCommandOutcome>),
    Unhandled(WireCommand),
}

impl WireDispatch {
    fn handled(outcome: WireCommandOutcome) -> Self {
        Self::Handled(Box::new(outcome))
    }
}

/// What the client learns synchronously from applying a command. Fresh domain
/// state arrives separately via `view_model()`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct WireCommandOutcome {
    /// The status the command raised at once, if any.
    pub status: Option<WireStatus>,
    /// Whether a tab-close command detached the agent, computed with the in-flight-aware
    /// `any_tab_active`; `None` for every other command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached: Option<bool>,
    /// The tab that took the session slot when a `CloseAgentTab` closed the tab holding it, so
    /// the browser can land on it; `None` for an extra tab's close and every other command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promoted: Option<String>,
    /// The opaque create-op id, set only for a synchronous create dispatch so a REST handler can
    /// resolve its exact new session; `None` otherwise, and for the from-PR create.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_op_id: Option<String>,
    /// The operation record that follows this command, set only when it was
    /// dispatched through [`Engine::apply_wire_operation`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    /// The final of the keyed busy in `status`, when the command already reached
    /// it inside the call; raised right after `status`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled: Option<WireStatus>,
    /// The operation record as it stood when the command answered, so the reply
    /// holds it even when the record is kept for no time at all.
    #[serde(skip)]
    pub operation: Option<Box<crate::operations::OperationView>>,
    /// The version the macro list, global environment, or provider list is at
    /// after a command that changes it, for the client's next whole-set save.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The effective global default provider after [`WireCommand::SaveProviders`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    /// The command's `config.toml` write outlasted the wait and is followed under
    /// `status`'s key, so the change is accepted but not yet saved.
    #[serde(skip)]
    pub still_writing: bool,
    /// The key of the busy following that write, whose final ends the change's record.
    #[serde(skip)]
    pub still_writing_key: Option<String>,
    /// Why a command whose `status` says it did not do what it asked was not
    /// made, or not wholly; `None` for a command that was made, and for one
    /// whose outcome only its record states.
    #[serde(skip)]
    pub not_made: Option<NotMade>,
}

/// Why a command the engine answered with a status saying it did not do what it
/// asked was not made, or not wholly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotMade {
    /// Declined for good: the same request fails the same way.
    Refused,
    /// Declined while something it needs is busy: the same request can
    /// succeed once that ends.
    InTheWay,
    /// [`Self::InTheWay`], while the running change whose record is
    /// `operation` holds what it needs.
    HeldBy {
        /// The record that follows the change in the way.
        operation: String,
    },
    /// Declined while another agent create or fork holds the one-at-a-time
    /// guard.
    CreateInFlight {
        /// The record that follows the create holding the guard, when one does.
        operation: Option<String>,
    },
    /// Declined because the list it was made against has changed since: the
    /// request can succeed once sent again against the list as it is now.
    ListChanged,
    /// Tried, and it failed part of the way.
    Failed,
    /// Made where dux keeps it now and not wholly saved: in the session
    /// database with `config.toml` not updated after it, or in memory with the
    /// session database not updated, so the next start can undo it.
    HalfSaved,
}

impl WireCommandOutcome {
    fn with_status(status: WireStatus) -> Self {
        Self {
            status: Some(status),
            ..Self::default()
        }
    }

    fn with_optional_status(status: Option<WireStatus>) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    fn with_close_tab(status: WireStatus, outcome: &CloseTabOutcome) -> Self {
        Self {
            status: Some(status),
            detached: Some(outcome.detached),
            promoted: outcome.promoted.as_ref().map(|t| t.as_str().to_string()),
            ..Self::default()
        }
    }

    fn quiet() -> Self {
        Self::default()
    }
}

/// Statuses produced by a web followup, plus the keys of the busies it resolved to a clear,
/// which the web actor dismisses; `WireStatus` cannot represent a clear.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebFollowupStatuses {
    /// The statuses to broadcast.
    pub statuses: Vec<WireStatus>,
    /// The keys of the busy statuses to dismiss.
    pub clear_keys: Vec<String>,
}

pub(crate) fn wire_status_from_reaction(reaction: &EventReaction) -> Option<WireStatus> {
    match reaction {
        EventReaction::Status(update) => Some(WireStatus::from_update(update)),
        EventReaction::Multi(items) => items.iter().find_map(wire_status_from_reaction),
        _ => None,
    }
}

/// The final of the keyed busy `answered`, when the same reaction already carries
/// it: a command that opens and finishes an operation in one call answers both.
pub(crate) fn settled_final_from_reaction(
    reaction: &EventReaction,
    answered: Option<&WireStatus>,
) -> Option<WireStatus> {
    let busy = answered.filter(|s| StatusTone::from_wire(&s.tone) == StatusTone::Busy)?;
    busy.key.as_ref()?;
    wire_statuses_from_reaction(reaction)
        .into_iter()
        .rev()
        .find(|status| {
            status.key == busy.key && StatusTone::from_wire(&status.tone) != StatusTone::Busy
        })
}

/// Whom a launch reaction reports to: the key its records wait on, the tab it
/// launched when the report names one, and whether it came up.
struct LaunchReport {
    key: String,
    tab_id: Option<String>,
    launched: bool,
}

/// The [`LaunchReport`] of a launch reaction, `None` for a create's launch; a failure
/// reported by agent reports under its [`crate::operations::launch_failure_key`].
fn launch_report(reaction: &EventReaction) -> Option<LaunchReport> {
    let tab = |tab_id: &str, launched| LaunchReport {
        key: crate::operations::launch_binding_key(tab_id),
        tab_id: Some(tab_id.to_string()),
        launched,
    };
    match reaction {
        EventReaction::AgentLaunchReadyView(outcome) => match &outcome.view {
            AgentLaunchReadyView::Reconnect { .. }
            | AgentLaunchReadyView::ResumeFallback { .. }
            | AgentLaunchReadyView::StartupAutoReopen => Some(tab(&outcome.tab_id, true)),
            AgentLaunchReadyView::SessionMissing => Some(tab(&outcome.tab_id, false)),
            AgentLaunchReadyView::CreateCommitted { .. }
            | AgentLaunchReadyView::CreatePersistFailed { .. } => None,
        },
        EventReaction::AgentLaunchFailedView(outcome) => match outcome.as_ref() {
            AgentLaunchFailedOutcome::Tab { tab_id, .. } => Some(tab(tab_id, false)),
            AgentLaunchFailedOutcome::Reconnect { session_id, .. }
            | AgentLaunchFailedOutcome::ForceReconnect { session_id, .. }
            | AgentLaunchFailedOutcome::StartupAutoReopen { session_id, .. } => {
                Some(LaunchReport {
                    key: crate::operations::launch_failure_key(session_id),
                    tab_id: None,
                    launched: false,
                })
            }
            // A ghost tab's failure finishes its records where it is decided,
            // since it says nothing on the screen.
            AgentLaunchFailedOutcome::ResumeFallback
            | AgentLaunchFailedOutcome::Create { .. }
            | AgentLaunchFailedOutcome::Silent => None,
        },
        _ => None,
    }
}

/// Named-field args for `finish_web_project_add`, so the adjacent `current_branch` and
/// `leading_branch` strings cannot be silently transposed at a call site.
struct WebProjectAdd<'a> {
    path: &'a str,
    display_name: String,
    current_branch: &'a str,
    leading_branch: &'a str,
    status_message: StatusText,
    /// Prefix for the "git succeeded but registration failed" error message.
    add_failed_prefix: &'a str,
    status_op_id: &'a Option<String>,
}

/// [`WebProjectAdd`] without an op to resolve, for
/// [`Engine::add_project_without_op`].
pub(crate) struct ProjectAdd<'a> {
    pub path: &'a str,
    pub display_name: String,
    pub current_branch: &'a str,
    pub leading_branch: &'a str,
    pub status_message: StatusText,
    /// Prefix for the "git succeeded but registration failed" error message.
    pub(crate) add_failed_prefix: &'a str,
}

/// What [`Engine::add_project_without_op`] did.
pub(crate) struct ProjectAddResult {
    /// The statuses the add said, as a caller with no op of its own shows them.
    pub statuses: Vec<WireStatus>,
    /// The project at the path and the engine's sentence about it, when the add
    /// was saved, is still being saved, or found that project already registered.
    pub added: Option<(String, StatusText)>,
}

impl ProjectAddResult {
    /// Why the add failed: its first error, or `fallback`.
    pub(crate) fn failure(&self, fallback: &StatusText) -> StatusText {
        self.statuses
            .iter()
            .find(|s| s.tone == "error")
            .map_or_else(
                || fallback.clone(),
                |s| StatusText::from_parts(s.message.clone(), s.segments.clone()),
            )
    }
}

/// The authoritative "added" status message from a `PersistProject::Add` reaction, or `None`
/// for any other reaction. It is the engine's real outcome, dedup message included.
/// What a project add answers: the busy of its `config.toml` write when that is
/// still running, since the add is not saved until it ends; else the added line.
pub(crate) fn added_project_status(reaction: &EventReaction) -> Option<WireStatus> {
    wire_statuses_from_reaction(reaction)
        .into_iter()
        .find(|status| {
            StatusTone::from_wire(&status.tone) == StatusTone::Busy && status.key.is_some()
        })
        .or_else(|| added_status_message(reaction).map(|message| WireStatus::new("info", message)))
        .or_else(|| wire_status_from_reaction(reaction))
}

pub(crate) fn added_status_message(reaction: &EventReaction) -> Option<StatusText> {
    if let EventReaction::ProjectPersistenceOutcome(outcome) = reaction
        && let ProjectPersistenceView::Added { status_message, .. } = &outcome.view
    {
        Some(status_message.clone())
    } else {
        None
    }
}

/// The project a project add created and the engine's sentence about it, in a
/// bare outcome or beside the busy of a `config.toml` write still running.
pub(crate) fn added_project(reaction: &EventReaction) -> Option<(String, StatusText)> {
    match reaction {
        EventReaction::ProjectPersistenceOutcome(outcome) => match &outcome.view {
            ProjectPersistenceView::Added {
                project_id,
                status_message,
            } => Some((project_id.clone(), status_message.clone())),
            _ => None,
        },
        EventReaction::Multi(items) => items.iter().find_map(added_project),
        _ => None,
    }
}

/// Resolve a project's display name: the trimmed user-supplied name, or the
/// path's basename when empty. Shared by the add-project followups.
pub(crate) fn display_project_name(name: &str, path: &str) -> String {
    if name.trim().is_empty() {
        PathBuf::from(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project")
            .to_string()
    } else {
        name.trim().to_string()
    }
}

/// Map a reaction to the user-facing statuses the async stream emits, flattening `Multi` so
/// background completions and failures reach web clients; the singular form is synchronous.
pub fn wire_statuses_from_reaction(reaction: &EventReaction) -> Vec<WireStatus> {
    match reaction {
        EventReaction::Status(update) => vec![WireStatus::from_update(update)],
        EventReaction::Multi(items) => items.iter().flat_map(wire_statuses_from_reaction).collect(),
        // Launch finals are resolved elsewhere (create engine-side, the rest in
        // `drive_web_launch_followup`), so both views emit nothing here to avoid a double status.
        #[expect(
            clippy::match_same_arms,
            reason = "named apart from the catch-all so the reason they emit nothing stays with them"
        )]
        EventReaction::AgentLaunchFailedView(_) | EventReaction::AgentLaunchReadyView(_) => vec![],
        EventReaction::OpenConfigReloadFailedModal(message) => {
            vec![
                WireStatus::new("error", format!("Config reload failed: {message}"))
                    .with_key(status_keys::CONFIG_RELOAD),
            ]
        }
        EventReaction::ProjectWorktreesArrived {
            project_id,
            result: Err(message),
            ..
        } => vec![
            WireStatus::new("error", format!("Failed to list worktrees: {message}")).with_key(
                format!("{}:{project_id}", status_keys::WORKTREE_LIST_PREFIX),
            ),
        ],
        _ => vec![],
    }
}

/// The keys a reaction dismisses, `Multi` flattened.
pub fn cleared_keys(reaction: &EventReaction) -> Vec<String> {
    match reaction {
        EventReaction::ClearStatus(key) => vec![key.clone()],
        EventReaction::Multi(items) => items.iter().flat_map(cleared_keys).collect(),
        _ => Vec::new(),
    }
}

/// Every question about the programs in a worktree that `reaction` settles.
pub fn settled_stop_programs(reaction: &EventReaction) -> Vec<&crate::folder_programs::Settle> {
    match reaction {
        EventReaction::StopProgramsSettled(settled) => vec![settled],
        EventReaction::Multi(items) => items.iter().flat_map(settled_stop_programs).collect(),
        _ => Vec::new(),
    }
}

/// Everything a delete report names about the agent it is about. An explicit input because the
/// web vanishes the session record before it authors the report.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeleteReportFacts {
    /// What every surface calls the agent.
    pub label: String,
    /// The provider behind it, empty only when the record could not be read.
    pub provider: String,
    /// The owning project, absent for a standalone agent and for one whose
    /// project went first.
    pub project_name: Option<String>,
    /// The branch the worktree was on. Empty for a standalone agent, whose
    /// removal arm names no branch at all.
    pub branch_name: String,
    /// The branch the agent was born on, for the drift note.
    pub initial_branch: String,
    /// Where the worktree is, named by the arms that leave it there.
    pub directory: String,
}

impl DeleteReportFacts {
    /// Read the facts off a live session record. The project name comes from
    /// the caller, which is the side holding the project list.
    pub fn from_session(
        session: &crate::model::AgentSession,
        project_name: Option<String>,
    ) -> Self {
        Self {
            label: session.display_label(),
            provider: session.provider.as_str().to_string(),
            project_name,
            // A standalone agent has no branch and reaches only the arms that
            // name none, so the empty fallbacks never render.
            branch_name: session.branch_name().unwrap_or_default().to_string(),
            initial_branch: session.initial_branch().unwrap_or_default().to_string(),
            directory: session.directory().to_string(),
        }
    }

    /// The same read off a finished delete cascade, which already carries the
    /// project it resolved.
    pub(crate) fn from_finish_outcome(outcome: &FinishDeleteSessionOutcome) -> Self {
        Self::from_session(
            &outcome.session,
            outcome.project.as_ref().map(|p| p.name.clone()),
        )
    }

    /// How every delete report opens: what went, with the facts that tell one agent from
    /// another. Either half is dropped when unknown rather than printed as a gap.
    fn agent_phrase(&self) -> StatusText {
        let agent = crate::status_text!["Deleted ", self.agent_noun()];
        match &self.project_name {
            Some(project) => crate::status_text![agent, " from project ", q(project)],
            None => agent,
        }
    }

    /// Which agent this is, in the words both surfaces use for it. The provider
    /// is dropped when the record could not be read rather than left as a gap.
    fn agent_noun(&self) -> StatusText {
        if self.provider.is_empty() {
            crate::status_text!["agent ", q(self.label)]
        } else {
            crate::status_text![n(self.provider), " agent ", q(self.label)]
        }
    }
}

/// The message for a worktree-removing delete that reported every branch's
/// fate: the current branch folded into the opening, the rest after it.
fn branch_outcomes_message(
    opening: StatusText,
    outcomes: &[crate::branch_history::BranchOutcome],
) -> StatusText {
    use crate::branch_history::{BranchFate, BranchRole};
    let current = outcomes
        .iter()
        .find(|outcome| outcome.role == BranchRole::Current);
    let mut message = match current.map(|outcome| (&outcome.name, &outcome.fate)) {
        Some((name, BranchFate::Deleted)) => crate::status_text![
            opening,
            ", removed its worktree and deleted its branch ",
            q(name),
            "."
        ],
        Some((name, BranchFate::AlreadyGone)) => crate::status_text![
            opening,
            " and removed its worktree. Its branch ",
            q(name),
            " was already gone."
        ],
        Some((name, BranchFate::Refused { reason })) => crate::status_text![
            opening,
            " and removed its worktree, but its branch ",
            q(name),
            " is still there. ",
            crate::git::branch_refusal_note(name, reason)
        ],
        _ => crate::status_text![opening, " and removed its worktree."],
    };
    if let Some(note) = crate::branch_history::branch_outcomes_note(outcomes) {
        message.push(" ");
        message.push(note);
    }
    message
}

/// What became of a standalone agent's folder `folder_label` when it was deleted.
fn folder_fate_message(
    opening: StatusText,
    folder_label: &str,
    folder: &crate::engine::FolderFate,
) -> StatusText {
    match folder {
        crate::engine::FolderFate::KeptChosen => crate::status_text![
            opening,
            ". Its folder ",
            q(folder_label),
            " was left untouched: dux never moves or removes a folder you chose for a \
             standalone agent. Anything the agent wrote there is still there."
        ],
        crate::engine::FolderFate::KeptCreated => crate::status_text![
            opening,
            ". Its folder ",
            q(folder_label),
            ", which dux created for it, was kept with everything the agent wrote there."
        ],
        crate::engine::FolderFate::KeptShared { agent } => crate::status_text![
            opening,
            ". Its folder ",
            q(folder_label),
            ", which dux created for it, was kept because agent ",
            n(agent),
            " still uses it."
        ],
        crate::engine::FolderFate::Deleting => crate::status_text![
            opening,
            ". Its folder ",
            q(folder_label),
            ", which dux created for it, is deleted once the agent has stopped."
        ],
    }
}

/// The delete of an agent in a worktree the person made: the worktree and its
/// branch are named, so nobody reads the delete as having touched either.
fn kept_as_yours(opening: StatusText, worktree_label: &str, branch: &str) -> StatusText {
    if branch.is_empty() {
        return crate::status_text![
            opening,
            ". Its worktree ",
            q(worktree_label),
            " stays as it is: you made it, and dux never removes it."
        ];
    }
    crate::status_text![
        opening,
        ". Its worktree ",
        q(worktree_label),
        " and its branch ",
        q(branch),
        " stay as they are: you made them, and dux never removes either."
    ]
}

/// User-facing message for a completed session deletion, varying by what happened to the
/// worktree. The one author of the sentence, so both surfaces say it the same way.
pub fn delete_session_status_message(
    facts: &DeleteReportFacts,
    removal: &WorktreeRemoval,
) -> StatusText {
    let opening = facts.agent_phrase();
    let branch = facts.branch_name.as_str();
    match removal {
        // A standalone agent: dux's record is gone and the user's folder is exactly as it was,
        // said explicitly because "Deleted agent X." alone reads as though something on disk went.
        WorktreeRemoval::NothingToRemove {
            folder_label,
            folder,
        } => folder_fate_message(opening, folder_label, folder),
        WorktreeRemoval::KeptAsYours { worktree_label } => {
            kept_as_yours(opening, worktree_label, branch)
        }
        // The worktree went and the branches stayed because they were not dux's to delete; name
        // each kept branch with its reason and how to remove it, since no dux surface can reach it.
        WorktreeRemoval::Performed {
            branches: crate::engine::RemovedBranches::Kept(reason),
        } => {
            crate::status_text![
                opening,
                " and removed its worktree. ",
                reason.kept_branches_note(branch, &facts.initial_branch)
            ]
        }
        WorktreeRemoval::Performed {
            branches: crate::engine::RemovedBranches::Outcomes(outcomes),
        } => branch_outcomes_message(opening, outcomes),
        WorktreeRemoval::Performed {
            branches: crate::engine::RemovedBranches::Deleted(branches),
        } => {
            let mut message = match &branches.branch {
                crate::git::BranchDeletion::Deleted => crate::status_text![
                    opening,
                    ", removed its worktree and deleted its branch ",
                    q(branch),
                    "."
                ],
                crate::git::BranchDeletion::AlreadyGone => crate::status_text![
                    opening,
                    " and removed its worktree. Its branch ",
                    q(branch),
                    " was already gone."
                ],
                // A branch git refused to delete is still there, so the line says so: it names
                // the branch, gives git's reason, and says what the user can do about it.
                crate::git::BranchDeletion::Refused { reason } => crate::status_text![
                    opening,
                    " and removed its worktree, but its branch ",
                    q(branch),
                    " is still there. ",
                    crate::git::branch_refusal_note(branch, reason)
                ],
            };
            // Said only when the agent drifted off the branch it was born on, so the ordinary
            // case reads as one branch and the drifted case never leaves the other unexplained.
            if let Some(note) = branches.initial_branch_note(&facts.initial_branch) {
                message.push(" ");
                message.push(note);
            }
            message
        }
        WorktreeRemoval::PreservedShared => {
            crate::status_text![
                opening,
                ". Its worktree was kept because other agents share it."
            ]
        }
        WorktreeRemoval::SkippedForSiblings => {
            crate::status_text![
                opening,
                ". Its worktree was kept even though you asked for it to go, because other \
                 agents still use it."
            ]
        }
        // The user did not ask for the worktree to go, so it is still on disk and
        // the line says where: no dux surface can reach it once the agent is gone.
        WorktreeRemoval::PreservedOrphan => {
            crate::status_text![
                opening,
                ". Its worktree was left on disk at ",
                q(facts.directory),
                "; remove it yourself if you no longer need it."
            ]
        }
    }
}

/// User-facing message for a delete whose worktree removal failed. The other half of the
/// report, naming the agent when the facts are known because its row is already gone.
pub fn delete_session_failure_message(
    facts: Option<&DeleteReportFacts>,
    error: &StatusText,
) -> StatusText {
    // The agent is gone and its worktree waits for an answer: the delete did
    // not fail, it asks.
    if let Some(ask) = error.ask() {
        let mut text = match facts {
            Some(facts) if !facts.label.is_empty() => {
                crate::status_text!["Deleted ", facts.agent_noun(), ". ", error]
            }
            _ => error.clone(),
        };
        text = text.with_ask(ask.clone());
        return text;
    }
    match facts {
        Some(facts) if !facts.label.is_empty() => crate::status_text![
            "Worktree delete failed for ",
            facts.agent_noun(),
            ": ",
            error
        ],
        _ => crate::status_text!["Worktree delete failed: ", error],
    }
}

/// User-facing message for a delete whose worktree was kept, `reason` saying why, or what the
/// removal did and left when `said` says it is whole sentences: the agent went, and nothing
/// failed.
pub fn delete_session_kept_message(
    facts: Option<&DeleteReportFacts>,
    reason: &StatusText,
    said: crate::engine::KeptSaid,
) -> StatusText {
    if matches!(
        said,
        crate::engine::KeptSaid::Whole | crate::engine::KeptSaid::AlreadyGone
    ) {
        return match facts {
            Some(facts) if !facts.label.is_empty() => {
                crate::status_text![facts.agent_phrase(), ". ", reason.clone()]
            }
            _ => crate::status_text!["Deleted the agent. ", reason.clone()],
        };
    }
    let reason = match reason.prose() {
        Some(prose) => StatusText::from(crate::engine::strip_trailing_period(prose)),
        None => StatusText::plain(reason.message().trim_end_matches('.')),
    };
    match facts {
        Some(facts) if !facts.label.is_empty() => crate::status_text![
            facts.agent_phrase(),
            ". Its worktree ",
            n(crate::home_path::shorten_home(Path::new(&facts.directory))),
            " was kept: ",
            reason,
            "."
        ],
        _ => crate::status_text!["The agent's worktree was kept: ", reason, "."],
    }
}

/// The final of a delete whose worktree was kept, said as `said`: a warning that waits,
/// because the agent's row was its last mention, unless the worktree was already gone, which
/// is a success.
pub fn delete_kept_final(text: StatusText, said: crate::engine::KeptSaid) -> crate::engine::Final {
    match said {
        crate::engine::KeptSaid::AlreadyGone => crate::engine::Final::info(text),
        crate::engine::KeptSaid::WhyKept | crate::engine::KeptSaid::Whole => {
            crate::engine::Final::warning(text).sticky()
        }
    }
}

/// The final of a delete whose worktree was kept: a warning that asks, when
/// the sentence carries a question, else a failure.
pub fn delete_failure_final(text: StatusText) -> crate::engine::Final {
    if text.ask().is_some() {
        // STICKY: a question the person answers.
        crate::engine::Final::warning(text).sticky()
    } else {
        crate::engine::Final::error(text)
    }
}

enum WireCommandMapping {
    Mapped(Command),
    Unhandled(WireCommand),
}

#[derive(Clone)]
struct SettingsUiBehaviorPatch {
    copy_on_select: Option<bool>,
    drag_selects_text: Option<bool>,
    compose_bar: Option<String>,
    mobile_accessory_bar: Option<bool>,
    upload_write_gitignore: Option<bool>,
    upload_pasted_text_chars: Option<usize>,
    auto_reopen_agents: Option<bool>,
    show_changes_pane: Option<bool>,
    always_show_tab_strip: Option<bool>,
    hide_finished_pull_requests: Option<bool>,
    tab_reaches_agent: Option<bool>,
    extended_keys: Option<String>,
}

impl SettingsUiBehaviorPatch {
    fn apply_to(self, config: &mut crate::config::Config) {
        if let Some(value) = self.copy_on_select {
            config.ui.copy_on_select = value;
        }
        if let Some(value) = self.drag_selects_text {
            config.ui.drag_selects_text = value;
        }
        if let Some(value) = self.compose_bar {
            config.ui.compose_bar = value;
        }
        if let Some(value) = self.mobile_accessory_bar {
            config.ui.mobile_accessory_bar = value;
        }
        if let Some(value) = self.upload_write_gitignore {
            config.ui.upload_write_gitignore = value;
        }
        if let Some(value) = self.upload_pasted_text_chars {
            config.ui.upload_pasted_text_chars =
                crate::config::normalized_upload_pasted_text_chars(value);
        }
        if let Some(value) = self.auto_reopen_agents {
            config.ui.auto_reopen_agents = value;
        }
        if let Some(value) = self.show_changes_pane {
            config.ui.show_changes_pane = value;
        }
        if let Some(value) = self.always_show_tab_strip {
            config.ui.always_show_tab_strip = value;
        }
        if let Some(value) = self.hide_finished_pull_requests {
            config.ui.hide_finished_pull_requests = value;
        }
        if let Some(value) = self.tab_reaches_agent {
            config.ui.tab_reaches_agent = value;
        }
        if let Some(value) = self.extended_keys {
            config.ui.extended_keys = value;
        }
    }
}

/// A [`SettingsPatch`] split by the part of the config each field lands in.
struct SettingsDomains {
    behavior: SettingsUiBehaviorPatch,
    display: SettingsUiDisplayPatch,
    defaults: SettingsDefaultsPatch,
    capabilities: SettingsCapabilitiesPatch,
}

impl SettingsPatch {
    fn into_domains(self) -> SettingsDomains {
        // The exhaustive destructure keeps a newly-added settings field from
        // compiling until it is assigned to one of the domain patches below.
        let SettingsPatch {
            quiet: _,
            copy_on_select,
            drag_selects_text,
            compose_bar,
            mobile_accessory_bar,
            upload_write_gitignore,
            upload_pasted_text_chars,
            auto_reopen_agents,
            show_changes_pane,
            web_notifications,
            always_show_tab_strip,
            hide_finished_pull_requests,
            tab_reaches_agent,
            extended_keys,
            nerd_font_icons,
            status_clear_seconds,
            attention_grace_seconds,
            hint_toast_limit,
            attention_indicator,
            attention_on_bell,
            pr_banner_position,
            hyperlinks,
            enable_randomized_pet_name_by_default,
            default_provider,
            disable_automated_welcome_screen,
            disable_release_notes,
            terminal_font_family,
            terminal_font_size,
        } = self;

        let behavior = SettingsUiBehaviorPatch {
            copy_on_select,
            drag_selects_text,
            compose_bar,
            mobile_accessory_bar,
            upload_write_gitignore,
            upload_pasted_text_chars,
            auto_reopen_agents,
            show_changes_pane,
            always_show_tab_strip,
            hide_finished_pull_requests,
            tab_reaches_agent,
            extended_keys,
        };
        let display = SettingsUiDisplayPatch {
            status_clear_seconds,
            attention_grace_seconds,
            hint_toast_limit,
            attention_indicator,
            attention_on_bell,
            pr_banner_position,
            disable_automated_welcome_screen,
            disable_release_notes,
            terminal_font_family,
            terminal_font_size,
            nerd_font_icons,
        };
        let defaults = SettingsDefaultsPatch {
            enable_randomized_pet_name_by_default,
            default_provider,
        };
        let capabilities = SettingsCapabilitiesPatch {
            web_notifications,
            hyperlinks,
        };
        SettingsDomains {
            behavior,
            display,
            defaults,
            capabilities,
        }
    }
}

#[derive(Clone)]
struct SettingsUiDisplayPatch {
    status_clear_seconds: Option<u16>,
    attention_grace_seconds: Option<u64>,
    hint_toast_limit: Option<u32>,
    attention_indicator: Option<bool>,
    attention_on_bell: Option<bool>,
    pr_banner_position: Option<String>,
    disable_automated_welcome_screen: Option<bool>,
    disable_release_notes: Option<bool>,
    terminal_font_family: Option<String>,
    terminal_font_size: Option<u16>,
    nerd_font_icons: Option<bool>,
}

impl SettingsUiDisplayPatch {
    fn apply_to(self, config: &mut crate::config::Config) {
        if let Some(value) = self.status_clear_seconds {
            config.ui.status_clear_seconds =
                clamp_nonzero(value, crate::config::MAX_STATUS_CLEAR_SECONDS);
        }
        if let Some(value) = self.attention_grace_seconds {
            config.ui.attention_grace_seconds =
                clamp_nonzero(value, crate::config::MAX_ATTENTION_GRACE_SECONDS);
        }
        if let Some(value) = self.hint_toast_limit {
            config.ui.hint_toast_limit = clamp_nonzero(value, crate::hints::MAX_HINT_TOAST_LIMIT);
        }
        if let Some(value) = self.attention_indicator {
            config.ui.attention_indicator = value;
        }
        if let Some(value) = self.attention_on_bell {
            config.ui.attention_on_bell = value;
        }
        if let Some(value) = self.pr_banner_position {
            config.ui.pr_banner_position = value;
        }
        if let Some(value) = self.disable_automated_welcome_screen {
            config.ui.disable_automated_welcome_screen = value;
        }
        if let Some(value) = self.disable_release_notes {
            config.ui.disable_release_notes = value;
        }
        if let Some(value) = self.terminal_font_family {
            config.ui.terminal_font_family =
                crate::config_effective::effective_terminal_font_family(&value);
        }
        if let Some(value) = self.terminal_font_size {
            config.ui.terminal_font_size = crate::config::normalized_terminal_font_size(value);
        }
        if let Some(value) = self.nerd_font_icons {
            config.ui.nerd_font_icons = value;
        }
    }
}

#[derive(Clone)]
struct SettingsDefaultsPatch {
    enable_randomized_pet_name_by_default: Option<bool>,
    default_provider: Option<String>,
}

impl SettingsDefaultsPatch {
    fn apply_to(self, config: &mut crate::config::Config) {
        if let Some(value) = self.enable_randomized_pet_name_by_default {
            config.defaults.enable_randomized_pet_name_by_default = value;
        }
        if let Some(value) = self.default_provider {
            config.set_default_provider(value);
        }
    }
}

#[derive(Clone)]
struct SettingsCapabilitiesPatch {
    web_notifications: Option<bool>,
    hyperlinks: Option<bool>,
}

impl SettingsCapabilitiesPatch {
    fn apply_to(self, config: &mut crate::config::Config) {
        if let Some(value) = self.web_notifications {
            config.capabilities.web_notifications = value;
        }
        if let Some(value) = self.hyperlinks {
            config.capabilities.hyperlinks = value;
        }
    }
}

fn validate_settings_patch(
    mut patch: SettingsPatch,
    config: &crate::config::Config,
) -> anyhow::Result<SettingsPatch> {
    use crate::answer::Refused;
    patch.pr_banner_position = patch
        .pr_banner_position
        .map(|raw| {
            crate::config_effective::PrBannerPosition::parse(&raw)
                .map(|position| position.as_str().to_string())
                .ok_or_else(|| {
                    Refused::invalid(
                        Some("ui.pr_banner_position"),
                        // quote-ok: a setting value, not a listed kind of name.
                        format!("unknown PR banner position \"{raw}\""),
                    )
                })
        })
        .transpose()?;
    patch.compose_bar = patch
        .compose_bar
        .map(|raw| {
            crate::config::ComposeBarMode::parse(&raw)
                .map(|mode| mode.as_str().to_string())
                .ok_or_else(|| {
                    Refused::invalid(
                        Some("ui.compose_bar"),
                        // quote-ok: a setting value, not a listed kind of name.
                        format!("unknown compose bar mode \"{raw}\""),
                    )
                })
        })
        .transpose()?;
    patch.extended_keys = patch
        .extended_keys
        .map(|raw| {
            crate::config::ExtendedKeysMode::parse(&raw)
                .map(|mode| mode.as_str().to_string())
                .ok_or_else(|| {
                    Refused::invalid(
                        Some("ui.extended_keys"),
                        // quote-ok: a setting value, not a listed kind of name.
                        format!("unknown extended keys mode \"{raw}\""),
                    )
                })
        })
        .transpose()?;
    if let Some(provider) = &patch.default_provider
        && !config.providers.commands.contains_key(provider.as_str())
    {
        let sentence = crate::provider::provider_not_configured(provider);
        return Err(Refused {
            segments: Some(sentence.segments().to_vec()),
            ..Refused::invalid(Some("defaults.provider"), sentence.plain())
        }
        .into());
    }
    Ok(patch)
}

/// The final a web default-branch checkout of `project_name` resolves to, for each
/// way the two-worker chain can end.
fn checkout_default_branch_final(
    project_name: &str,
    o: &crate::engine::WebCheckoutOutcome,
) -> crate::engine::Final {
    use crate::engine::{Final, WebCheckoutOutcome};
    match o {
        // STICKY on a failed save: the base did not move, and the fix (a full disk, a locked
        // database) is outside the toast, followed by running the checkout again.
        WebCheckoutOutcome::Ok {
            target_branch,
            base,
        } => match base.save_failure_message(project_name, target_branch) {
            Some(message) => Final::error(message).sticky(),
            None => Final::info(crate::engine::checkout_default_branch_message(
                project_name,
                target_branch,
                base,
            )),
        },
        // STICKY: the checkout stopped part-way, so the repository is on whatever branch it
        // landed on and the fix is in the user's terminal.
        WebCheckoutOutcome::Failed {
            target_branch,
            repo_path,
        } => Final::error(crate::status_text![
            "Couldn't check out ",
            q(target_branch),
            " in ",
            n(repo_path),
            ". Resolve in your terminal and retry."
        ])
        .sticky(),
        // STICKY on a failed save: the base did not move, and the fix (a full disk, a locked
        // database) is outside the toast, followed by running the checkout again.
        WebCheckoutOutcome::AlreadyLeading {
            current_branch,
            base,
        } => match base.save_failure_message(project_name, current_branch) {
            Some(message) => Final::error(message).sticky(),
            None => Final::info(crate::engine::already_on_default_branch_message(
                project_name,
                current_branch,
                base,
            )),
        },
        // STICKY: dux cannot proceed and asks the user to settle the repository's default
        // branch by hand before retrying.
        WebCheckoutOutcome::Heuristic { current_branch } => Final::error(crate::status_text![
            "Can't determine the default branch for project ",
            q(project_name),
            " while it is on ",
            q(current_branch),
            ". Resolve the default branch in your terminal and retry."
        ])
        .sticky(),
        WebCheckoutOutcome::InspectFailed { error } => Final::error(crate::status_text![
            "Couldn't inspect the default branch for project ",
            q(project_name),
            format!(": {}", error)
        ]),
    }
}

/// The final a web check-out-and-add resolves to, for each way it can end.
fn add_project_final(o: &crate::engine::WebAddProjectOutcome) -> crate::engine::Final {
    use crate::engine::{Final, WebAddProjectOutcome};
    match o {
        WebAddProjectOutcome::Added { status_message } => Final::info(status_message.clone()),
        // STICKY: the project was added but the branch switch did not happen, so the checkout
        // is not where the user asked and the message sends them to their terminal.
        WebAddProjectOutcome::SwitchFailed {
            target_branch,
            repo_path,
        } => Final::error(crate::status_text![
            "Couldn't check out ",
            q(target_branch),
            " in ",
            n(repo_path),
            ". Resolve in your terminal and retry."
        ])
        .sticky(),
        WebAddProjectOutcome::AddFailed { message } => Final::error(message.clone()),
    }
}

/// The default branch a check-out-and-add of the repository at `validated` switches to, with
/// HEAD on `branch` (`None` when detached) and `origin/HEAD` naming `remote_default`.
///
/// # Errors
///
/// Fails when no default branch is known for certain: a heuristic guess, or a detached HEAD
/// with no `origin/HEAD`.
pub(crate) fn checkout_default_target(
    validated: &Path,
    branch: Option<&str>,
    remote_default: Option<String>,
) -> anyhow::Result<String> {
    Ok(match branch {
        // On a normal HEAD: require a known default other than the branch itself.
        Some(current) => match remote_default {
            Some(default_branch) if default_branch != current => default_branch,
            _ => anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "Cannot determine a default branch to check out for ",
                q(validated.display()),
                ". Switch branches in your terminal and retry."
            ])),
        },
        None => match remote_default {
            Some(default) => default,
            None => anyhow::bail!(
                "HEAD is detached and no remote default branch (origin/HEAD) is \
                     configured; check out a branch first."
            ),
        },
    })
}

/// The final a web delete resolves to, for each way its worktree removal can end.
fn delete_final(o: &crate::engine::WebDeleteOutcome) -> crate::engine::Final {
    use crate::engine::{Final, WebDeleteOutcome};
    match o {
        // STICKY: a branch git refused to delete is still on disk and only the user can clear
        // it, and the worktree that named it is gone, so a timed-out toast would lose the
        // last mention of it.
        WebDeleteOutcome::Succeeded {
            message,
            refused: true,
        } => Final::warning(message.clone()).sticky(),
        WebDeleteOutcome::Succeeded { message, .. } => Final::info(message.clone()),
        WebDeleteOutcome::SucceededGone => Final::info("Agent and worktree removed."),
        // STICKY: the agent row is gone but its worktree is still on disk, leaving an orphaned
        // directory only `git worktree remove` clears; the sentence is authored at the call site.
        WebDeleteOutcome::Failed { message } => delete_failure_final(message.clone()).sticky(),
        WebDeleteOutcome::Kept { message, said } => delete_kept_final(message.clone(), *said),
        // STICKY: same half-done delete from the other side, the worktree went but the records
        // did not, so the agent can come back on restart.
        WebDeleteOutcome::CleanupFailed { message } => {
            Final::error(format!("Session cleanup failed: {message}")).sticky()
        }
    }
}

/// Whether every variable `changes` sets may be saved: an agent's launch
/// refuses what this refuses, and the editors cannot hold a value on more than
/// one line. A removal is not checked, so a variable saved with a name no agent
/// accepts (from config.toml) can still be removed.
///
/// # Errors
///
/// Fails, without quoting the value, on the first variable that may not be set.
pub fn check_project_env_changes(changes: &BTreeMap<String, Option<String>>) -> anyhow::Result<()> {
    for (name, value) in changes {
        if let Some(value) = value {
            crate::client::workspace::check_project_env_var(name, value)?;
        }
    }
    Ok(())
}

impl Engine {
    /// Reconstruct and dispatch a wire command, returning a wire-safe outcome.
    ///
    /// # Errors
    ///
    /// Fails when the command is refused, would change a row another device drives, is in the
    /// way of a running operation, would end somebody else's terminal, or fails to apply.
    pub fn apply_wire(&mut self, command: WireCommand) -> anyhow::Result<WireCommandOutcome> {
        // Stamp the synchronous result with the current command origin; deferred busies and
        // finals capture their own when minted. Clear the create-op slot first, so the value
        // read back is only this command's create.
        self.last_created_op_id = None;
        if let WireCommand::SaveProviders {
            providers,
            default_provider,
            version,
        } = &command
        {
            self.preflight_provider_save(
                providers,
                default_provider.as_deref(),
                version.as_deref(),
            )?;
        }
        self.admit_row_change(&crate::engine::row_guard::row_change(&command))?;
        self.admit_wire(&command)?;
        // The changes this dispatches to an engine method directly; the ones
        // it turns into a `Command` are guarded in `Engine::apply`.
        let reservation = self.guard_wire(&command)?;
        // A recreate stops the tabs it restarts only once its checkout lands, and a stop of
        // named programs ends them on a worker, each under the key its busy runs on, so what
        // it reserved stays reserved until that key's final.
        let holds_until_final = matches!(
            command,
            WireCommand::RecreateWorkingCopy {
                restart_tabs: true,
                ..
            } | WireCommand::StopProgramsAndDeleteWorktree { .. }
        );
        let set = match &command {
            WireCommand::UpdateMacros { .. }
            | WireCommand::SetMacro { .. }
            | WireCommand::RemoveMacro { .. } => Some(StaleSet::Macros),
            WireCommand::PersistGlobalEnv { .. }
            | WireCommand::SetGlobalEnvVar { .. }
            | WireCommand::RemoveGlobalEnvVar { .. } => Some(StaleSet::GlobalEnv),
            WireCommand::SaveProviders { .. } => Some(StaleSet::Providers),
            _ => None,
        };
        self.late_config_saves.begin_command();
        let mut outcome = self.apply_wire_inner(command)?;
        outcome.still_writing_key = self.late_config_saves.command_left_writing();
        outcome.still_writing = outcome.still_writing_key.is_some();
        if holds_until_final
            && let Some(reservation) = reservation
            && let Some(key) = outcome
                .status
                .as_ref()
                .and_then(|status| status.key.clone())
        {
            reservation.until_final(&key);
        }
        outcome.version = set.map(|set| match set {
            StaleSet::Macros => macros_version(&self.config.macros),
            StaleSet::GlobalEnv => global_env_version(&self.config.env),
            StaleSet::Providers => providers_version(&self.config),
        });
        if set == Some(StaleSet::Providers) {
            outcome.default_provider = Some(self.config.default_provider().as_str().to_string());
        }
        if let Some(status) = outcome.status.as_mut() {
            status.scope = self.current_origin.clone();
        }
        // Surface the create op id (set by a synchronous `DispatchCreateAgentRequest`
        // dispatch) so the REST create handler can correlate its exact new session.
        outcome.created_op_id = self.last_created_op_id.take();
        Ok(outcome)
    }

    fn apply_wire_inner(&mut self, command: WireCommand) -> anyhow::Result<WireCommandOutcome> {
        // Checked against the config as the request finds it, before a reload
        // can defer the save, and before its version is: only what the set
        // adds or changes, so a variable written by hand that dux would not
        // take stays savable.
        if let WireCommand::PersistGlobalEnv { env, .. } = &command {
            for (name, value) in env {
                if self.config.env.get(name) != Some(value) {
                    crate::config::check_global_env_var(name, value)?;
                }
            }
        }
        // A move that carries the list it was computed from is checked and
        // applied whole here, before the commands that only know the new order.
        let command = match command {
            WireCommand::ApplySidebarOrder { order } => {
                self.apply_sidebar_order(order)?;
                return Ok(WireCommandOutcome::quiet());
            }
            WireCommand::ReorderProjects {
                project_ids,
                expected_project_ids: Some(expected),
            } => {
                self.reorder_projects_expecting(&expected, &project_ids)?;
                return Ok(WireCommandOutcome::quiet());
            }
            WireCommand::ReorderAgentTabs {
                session_id,
                tab_ids,
                expected_tab_ids: Some(expected),
            } => {
                self.reorder_agent_tabs_expecting(&session_id, &expected, &tab_ids)?;
                return Ok(WireCommandOutcome::quiet());
            }
            other => other,
        };
        // The groups own disjoint sets of variants, so the order they are offered in does not
        // matter; what no group claims uses the shared tail below.
        let mut pending = command;
        for dispatch in [
            Self::dispatch_project_command,
            Self::dispatch_agent_command,
            Self::dispatch_agent_tab_command,
            Self::dispatch_preference_command,
            Self::dispatch_pull_request_command,
        ] {
            match dispatch(self, pending)? {
                WireDispatch::Handled(outcome) => return Ok(*outcome),
                WireDispatch::Unhandled(command) => pending = command,
            }
        }
        let core = self.wire_to_command(pending)?;
        self.declined = None;
        let reaction = self.apply(core)?;
        if let EventReaction::BeginDeleteSessionView(view) = &reaction
            && matches!(view.outcome, BeginDeleteSessionOutcome::Checking { .. })
        {
            self.note_look_asked_by_browser(&view.session_id);
        }
        let declined = self.declined.take();
        let mut status = wire_status_from_reaction(&reaction);
        if status.is_none() {
            status = self.drive_delete_followup(&reaction).into_iter().next();
        }
        let settled = settled_final_from_reaction(&reaction, status.as_ref());
        let not_made = match &reaction {
            EventReaction::BeginDeleteSessionView(view) => match &view.outcome {
                BeginDeleteSessionOutcome::Refused { .. } => Some(NotMade::Refused),
                BeginDeleteSessionOutcome::AlreadyInFlight
                | BeginDeleteSessionOutcome::TabLaunching => Some(NotMade::InTheWay),
                // An inline delete removes the agent's record before anything
                // else, so a record still here is a delete that failed.
                BeginDeleteSessionOutcome::Inline { .. }
                    if self.sessions.iter().any(|s| s.id == view.session_id) =>
                {
                    Some(NotMade::Failed)
                }
                BeginDeleteSessionOutcome::Inline { .. }
                | BeginDeleteSessionOutcome::NotFound
                | BeginDeleteSessionOutcome::Checking { .. }
                | BeginDeleteSessionOutcome::AsyncStarted { .. } => None,
            },
            _ => declined,
        };
        Ok(WireCommandOutcome {
            settled,
            not_made,
            ..WireCommandOutcome::with_optional_status(status)
        })
    }

    /// Answer the commands that add a project or prepare its checkout.
    fn dispatch_project_command(&mut self, command: WireCommand) -> anyhow::Result<WireDispatch> {
        match command {
            // Saved on the project-persistence worker, so the generic tail would answer success
            // before anything was written. Refused here, so no caller is told a setting was saved
            // that was not.
            WireCommand::UpdateProjectProvider { .. }
            | WireCommand::UpdateProjectAutoReopen { .. }
            | WireCommand::UpdateProjectStartupCommand { .. }
            | WireCommand::ChangeProjectEnv { .. } => {
                anyhow::bail!(
                    "a project setting is not saved through apply_wire, which would answer \
                     before the write: use Engine::dispatch_project_setting and wait for the \
                     ProjectPersistenceCompleted carrying the id it returns"
                )
            }
            WireCommand::CheckoutProjectDefaultBranch { project_id } => {
                self.declined = None;
                let status = self.checkout_project_default_branch(&project_id)?;
                let not_made = self.declined.take();
                Ok(WireDispatch::handled(WireCommandOutcome {
                    not_made,
                    ..WireCommandOutcome::with_status(status)
                }))
            }
            WireCommand::ChangeProjectBaseBranch { project_id, branch } => {
                let update = self.change_project_base_branch(&project_id, &branch)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&update),
                )))
            }
            WireCommand::AddProjectCheckoutDefault {
                path,
                name,
                checked,
            } => {
                let status = self.add_project_checkout_default(&path, name, checked)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::AddProjectCreateInitialCommit {
                path,
                name,
                checked,
            } => {
                let status = self.add_project_create_initial_commit(&path, name, checked)?;
                Ok(WireDispatch::handled(
                    WireCommandOutcome::with_optional_status(status),
                ))
            }
            WireCommand::AddProjectInitRepo {
                path,
                name,
                checked,
            } => {
                let status = self.add_project_init_repo(&path, name, checked)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            // The engine command's own entry, told a browser asked so the web
            // layer drives the follow-up.
            WireCommand::CloneProject {
                url,
                path,
                agent_name,
                random_name,
                pull_request,
                add_existing,
                review_copy,
            } => {
                let request = crate::clone_project::CloneRequest {
                    url,
                    path,
                    agent_name,
                    random_name,
                    pull_request,
                    add_existing,
                    review_copy,
                };
                let busy = self
                    .begin_clone_project(&request, crate::engine::CloneAskedBy::Browser)
                    .map_err(|refused| anyhow::anyhow!("{refused}"))?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&busy),
                )))
            }
            WireCommand::AddProject { .. } => {
                // Add returns ProjectPersistenceOutcome rather than Status.
                // Surface Added explicitly and relay rollback errors verbatim.
                let core = self.wire_to_command(command)?;
                self.declined = None;
                let reaction = self.apply(core)?;
                let not_made = self.declined.take();
                let status = added_project_status(&reaction);
                Ok(WireDispatch::handled(WireCommandOutcome {
                    not_made,
                    ..WireCommandOutcome::with_optional_status(status)
                }))
            }
            other => Ok(WireDispatch::Unhandled(other)),
        }
    }

    /// Answer the commands that create, reshape or stop an agent session.
    fn dispatch_agent_command(&mut self, command: WireCommand) -> anyhow::Result<WireDispatch> {
        match command {
            WireCommand::RenameSession {
                session_id,
                title,
                rename_branch,
            } => {
                let branch = if rename_branch {
                    crate::engine::BranchRename::AlsoTheBranch
                } else {
                    crate::engine::BranchRename::NameOnly
                };
                let status = self.rename_session(&session_id, &title, branch)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ReconnectSession { session_id, force } => {
                let mode = if force {
                    crate::engine::ReconnectMode::Force
                } else {
                    crate::engine::ReconnectMode::Normal
                };
                let status = self.reconnect_session(&session_id, mode)?;
                Ok(WireDispatch::handled(
                    WireCommandOutcome::with_optional_status(status),
                ))
            }
            WireCommand::RerunStartupCommand { session_id } => {
                let status = self.rerun_startup_command(&session_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ChangeAgentProvider {
                session_id,
                provider,
            } => {
                let status = self.change_agent_provider_wire(&session_id, &provider)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::CreateAgentFromPr {
                project_id,
                pr,
                name,
                review_copy,
                review_copy_warned,
                review_copy_by_flag,
                ask_id,
            } => {
                let consent = crate::worker::ReviewCopyConsent::from_request(
                    crate::worker::ReviewCopyAnswer {
                        agreed: review_copy,
                        by_flag: review_copy_by_flag,
                    },
                    review_copy_warned,
                );
                let status = self.create_agent_from_pr(&project_id, &pr, &name, consent, ask_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::KillSessionPty { session_id } => {
                let (status, detached) = self.kill_session_pty(&session_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome {
                    status: Some(status),
                    detached: Some(detached),
                    ..WireCommandOutcome::default()
                }))
            }
            WireCommand::DetachAgent { session_id, force } => {
                let status = if force {
                    self.force_detach_agent(&session_id)?
                } else {
                    self.detach_agent(&session_id)?
                };
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::RecreateWorkingCopy {
                session_id,
                restart_tabs,
            } => {
                let status = self.recreate_working_copy_wire(&session_id, restart_tabs.into())?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            other => Ok(WireDispatch::Unhandled(other)),
        }
    }

    /// Answer the commands that close, stop, retarget or focus one tab of an
    /// agent.
    fn dispatch_agent_tab_command(&mut self, command: WireCommand) -> anyhow::Result<WireDispatch> {
        match command {
            WireCommand::CloseAgentTab {
                session_id,
                tab_id,
                force,
            } => {
                if let Some(status) = self.close_closing_tab(&session_id, &tab_id, force.into()) {
                    // Its program was already shutting down, so this close detaches nothing.
                    return Ok(WireDispatch::handled(WireCommandOutcome {
                        detached: Some(false),
                        ..WireCommandOutcome::with_status(WireStatus::from_update(&status))
                    }));
                }
                let (status, outcome) = self.close_agent_tab_wire(&session_id, &tab_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_close_tab(
                    status, &outcome,
                )))
            }
            WireCommand::StartNewConversation {
                session_id,
                tab_id,
                pty_size,
            } => {
                let reaction = self.start_new_conversation(&session_id, &tab_id, pty_size)?;
                if let crate::engine::EventReaction::DispatchAgentLaunchView(view) = &reaction
                    && !view.launched
                {
                    let message = view.status.as_ref().map_or_else(
                        || "The new conversation could not be started.".to_string(),
                        |status| status.message.clone(),
                    );
                    if view.failed {
                        return Err(crate::answer::Failed(anyhow::anyhow!(message)).into());
                    }
                    anyhow::bail!(crate::answer::Refused::prose(
                        crate::prose::Prose::new().text(message)
                    ));
                }
                Ok(WireDispatch::handled(WireCommandOutcome::quiet()))
            }
            WireCommand::StopAgentTab { session_id, tab_id } => {
                let (status, detached) = self.stop_agent_tab_wire(&session_id, &tab_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome {
                    status: Some(status),
                    detached: Some(detached),
                    ..WireCommandOutcome::default()
                }))
            }
            WireCommand::ChangeAgentTabProvider {
                session_id,
                tab_id,
                provider,
            } => {
                let status = self.change_tab_provider_wire(&session_id, &tab_id, &provider)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::MakeAgentTabFirst { session_id, tab_id } => {
                let status = self.make_tab_first_wire(&session_id, &tab_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::SetLastFocusedTab { session_id, tab_id } => {
                self.set_last_focused_tab(&session_id, tab_id.as_deref())?;
                // Focus changes are high-frequency and user-paced, so they do
                // not surface a toast or status.
                Ok(WireDispatch::handled(WireCommandOutcome::quiet()))
            }
            other => Ok(WireDispatch::Unhandled(other)),
        }
    }

    /// Answer the commands that change a stored preference or a service
    /// dux talks to.
    fn dispatch_preference_command(
        &mut self,
        command: WireCommand,
    ) -> anyhow::Result<WireDispatch> {
        match command {
            WireCommand::SetChangesPaneVisible { visible } => {
                let status = self.set_changes_pane_visible(if visible {
                    PaneVisibility::Shown
                } else {
                    PaneVisibility::Hidden
                });
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::SetInstanceIdentity { title, favicon } => {
                let status = self.set_instance_identity(title, favicon)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::SetSettings(patch) => {
                // `set_settings` decides its own status presence: a quiet
                // accessory-bar-only patch succeeds with `None` (no toast).
                let status = self.set_settings(patch)?;
                Ok(WireDispatch::handled(
                    WireCommandOutcome::with_optional_status(status),
                ))
            }
            WireCommand::SaveProviders {
                providers,
                default_provider,
                version,
            } => {
                let status =
                    self.save_providers_wire(&providers, default_provider, version.as_deref())?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ToggleRandomizedPetNameDefault {} => {
                let status = self.toggle_randomized_pet_name_default();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::TogglePrBannerPosition {} => {
                let status = self.toggle_pr_banner_position();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::SetAgentSort { sort } => {
                if crate::config_effective::parse_agent_sort(&sort).is_none() {
                    return Err(crate::answer::Refused::invalid(
                        Some("sort"),
                        unknown_agent_sort(&sort).message(),
                    )
                    .into());
                }
                let status = self.set_agent_sort(&sort);
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ToggleCopyOnSelect {} => {
                let status = self.toggle_copy_on_select();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ToggleAlwaysShowTabStrip {} => {
                let status = self.toggle_always_show_tab_strip();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::ToggleHideFinishedPullRequests {} => {
                let update = self.toggle_hide_finished_pull_requests();
                Ok(pull_request_change_answer(&update, None))
            }
            WireCommand::ToggleTabReachesAgent {} => {
                let status = self.toggle_tab_reaches_agent();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    status,
                )))
            }
            WireCommand::SetTailscaleMode { mode } => {
                self.set_tailscale_mode(&mode)?;
                // The serve layer reports the listener outcome; a status here
                // would produce two toasts for one gesture.
                Ok(WireDispatch::handled(WireCommandOutcome::quiet()))
            }
            WireCommand::ToggleGithubIntegration {} => {
                Ok(WireDispatch::handled(self.toggle_github_integration()?))
            }
            WireCommand::RecheckGithub {} => {
                let update = self.request_gh_recheck();
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&update),
                )))
            }
            other => Ok(WireDispatch::Unhandled(other)),
        }
    }

    /// Answer the commands that change an agent's pull requests.
    fn dispatch_pull_request_command(
        &mut self,
        command: WireCommand,
    ) -> anyhow::Result<WireDispatch> {
        match command {
            WireCommand::AttachPullRequest {
                session_id,
                host,
                owner_repo,
                number,
                title,
                state,
                url,
            } => {
                let made = self.apply_pr_attach(
                    &session_id,
                    &host,
                    &owner_repo,
                    number,
                    &title,
                    &state,
                    &url,
                )?;
                match made {
                    crate::engine::PrAttachMade::Saved(message) => Ok(WireDispatch::handled(
                        WireCommandOutcome::with_status(WireStatus::new("info", message)),
                    )),
                    crate::engine::PrAttachMade::Held(message) => {
                        self.declined = Some(NotMade::HalfSaved);
                        let update = StatusUpdate::error(message);
                        Ok(pull_request_change_answer(&update, self.declined.take()))
                    }
                    crate::engine::PrAttachMade::NotSaved(message) => {
                        self.declined = Some(NotMade::Failed);
                        let update = StatusUpdate::error(message);
                        Ok(pull_request_change_answer(&update, self.declined.take()))
                    }
                }
            }
            WireCommand::RefreshPullRequests { session_id } => {
                let update = self.refresh_pull_requests(&session_id)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&update),
                )))
            }
            WireCommand::StopProgramsAndDeleteWorktree { target } => {
                let update = self.stop_programs_and_delete_worktree(target)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&update),
                )))
            }
            WireCommand::KeepWorktreeWithPrograms {
                asked,
                project_id,
                folder,
            } => {
                let update = self.keep_worktree_with_programs(&asked, &project_id, &folder)?;
                Ok(WireDispatch::handled(WireCommandOutcome::with_status(
                    WireStatus::from_update(&update),
                )))
            }
            other => {
                self.declined = None;
                let update = match other {
                    WireCommand::DetachPullRequest { session_id, pr } => {
                        self.detach_pull_request(&session_id, &pr.key())?
                    }
                    WireCommand::HidePullRequest { session_id, pr } => {
                        self.hide_pull_request(&session_id, &pr.key())?
                    }
                    WireCommand::ShowPullRequest { session_id, pr } => {
                        self.show_pull_request(&session_id, &pr.key())?
                    }
                    WireCommand::SetPullRequestSort { session_id, mode } => {
                        self.set_pull_request_sort(&session_id, mode.into())?
                    }
                    WireCommand::MovePullRequest { session_id, pr, to } => {
                        self.move_pull_request(&session_id, &pr.key(), to.into())?
                    }
                    WireCommand::ReorderPullRequests { session_id, order } => {
                        let order: Vec<crate::model::PrKey> =
                            order.iter().map(crate::viewmodel::PrKeyView::key).collect();
                        self.reorder_pull_requests(&session_id, &order)?
                    }
                    other => return Ok(WireDispatch::Unhandled(other)),
                };
                Ok(pull_request_change_answer(&update, self.declined.take()))
            }
        }
    }

    /// Persist the Changes pane's visibility (`ui.show_changes_pane`) so it survives a restart.
    /// Written lazily: the queue coalesces toggles and logs a disk failure, with no rollback.
    fn set_changes_pane_visible(&mut self, visibility: PaneVisibility) -> WireStatus {
        let visible = visibility == PaneVisibility::Shown;
        // The engine decides what the pane's visibility means for its own work,
        // such as the plain-folder watch, as the terminal UI's toggle does.
        self.set_changes_pane_visibility(if visible {
            crate::engine::ChangesPaneVisibility::Shown
        } else {
            crate::engine::ChangesPaneVisibility::Hidden
        });
        // Idempotent: skip the disk write when nothing changes (also blunts a
        // client that spams the toggle).
        if self.config.ui.show_changes_pane == visible {
            let message = if visible {
                "Changes pane is already shown."
            } else {
                // The pane (and its actions menu) is already gone from the screen, so this
                // answer carries the same reopen directions as the hide itself.
                "Changes pane is already hidden. Reopen it from the show button in the header, or set it permanently in Preferences."
            };
            // Quiet only when the pane is (or already was) shown: the pane is right there. Both
            // hidden answers stay loud, because they name the way back to something just gone.
            return quiet_web_when(
                WireStatus::new("info", message.to_string()),
                if visible {
                    WebScreen::ShowsTheOutcome
                } else {
                    WebScreen::LacksTheOutcome
                },
            );
        }
        self.config.ui.show_changes_pane = visible;
        self.config_writer.save_lazy(self.config.clone());
        let message = if visible {
            "Changes pane shown. Hide it again from the Changes actions menu, or set it permanently in Preferences."
        } else {
            "Changes pane hidden. Reopen it from the show button in the header, or set it permanently in Preferences."
        };
        quiet_web_when(
            WireStatus::new("info", message.to_string()),
            if visible {
                WebScreen::ShowsTheOutcome
            } else {
                WebScreen::LacksTheOutcome
            },
        )
    }

    /// Tell the engine whether a saved setting says the Changes pane is shown,
    /// when the patch that saved it named the setting.
    fn follow_changes_pane_visibility(&mut self, visible: Option<bool>) {
        if let Some(visible) = visible {
            self.set_changes_pane_visibility(if visible {
                crate::engine::ChangesPaneVisibility::Shown
            } else {
                crate::engine::ChangesPaneVisibility::Hidden
            });
        }
    }

    /// The config with `apply`'s change, refused while it would change something
    /// a save still being written holds, even to what memory has now.
    fn settings_candidate(
        &self,
        apply: impl Fn(&mut crate::config::Config) + Copy,
    ) -> anyhow::Result<crate::config::Config> {
        if let Some(refusal) = self.change_in_the_way(apply) {
            return Err(BusyRefusal(refusal.to_string()).into());
        }
        let mut candidate = self.config.clone();
        apply(&mut candidate);
        Ok(candidate)
    }

    /// Save a settings candidate memory has not taken: `None` once it is saved, the
    /// busy while it is still being written, and dux's own failure to write as one.
    fn save_settings_candidate(
        &mut self,
        candidate: crate::config::Config,
        subject: &str,
    ) -> anyhow::Result<Option<WireStatus>> {
        match self.save_config_waited(candidate, subject) {
            crate::engine::WaitedSave::Saved => Ok(None),
            crate::engine::WaitedSave::NotSaved(why) => {
                Err(PersistenceError(format!("saving to config failed: {why}")).into())
            }
            crate::engine::WaitedSave::InTheWay(refusal) => {
                Err(BusyRefusal(refusal.to_string()).into())
            }
            crate::engine::WaitedSave::StillWriting(busy) => {
                Ok(Some(WireStatus::from_update(&busy)))
            }
        }
    }

    /// Persist the browser tab title and favicon color, writing a candidate first so the
    /// endpoint answers success or failure synchronously. An empty body is a no-op; a bad
    /// favicon is rejected.
    fn set_instance_identity(
        &mut self,
        title: Option<String>,
        favicon: Option<String>,
    ) -> anyhow::Result<WireStatus> {
        // Empty body: nothing to do, so skip the write and the fan-out. Loud, because silence
        // here is indistinguishable from a silent error.
        if title.is_none() && favicon.is_none() {
            return Ok(WireStatus::new("info", "Nothing to update."));
        }
        let title = title.map(|raw| crate::config_effective::effective_server_title(&raw));
        let favicon = match favicon {
            Some(raw) => Some(
                crate::config_effective::parse_server_favicon(&raw).ok_or_else(|| {
                    crate::answer::Refused::invalid(
                        Some("favicon"),
                        // quote-ok: a setting value, not a listed kind of name.
                        format!("unknown favicon color \"{raw}\""),
                    )
                })?,
            ),
            None => None,
        };
        let apply = |config: &mut crate::config::Config| {
            if let Some(title) = &title {
                config.server.title.clone_from(title);
            }
            if let Some(favicon) = &favicon {
                config.server.favicon.clone_from(favicon);
            }
        };
        let candidate = self.settings_candidate(apply)?;
        // Idempotent: skip the write (and the fan-out) when nothing changed.
        if candidate.server.title == self.config.server.title
            && candidate.server.favicon == self.config.server.favicon
        {
            // Loud: the write did nothing because the state already held.
            return Ok(WireStatus::new("info", "Instance identity unchanged."));
        }
        // Persist eagerly so a disk failure is surfaced before the endpoint
        // replies; only commit to the running config once the write succeeds.
        if let Some(busy) =
            self.save_settings_candidate(candidate.clone(), "the instance name and favicon")?
        {
            return Ok(busy);
        }
        self.config.server.title = candidate.server.title;
        self.config.server.favicon = candidate.server.favicon;
        // Loud: a tab title and a favicon are about as small as an indicator
        // gets, and a change that lands on one is owed its confirmation.
        Ok(WireStatus::new(
            "info",
            "Instance name and favicon updated.",
        ))
    }

    /// Persist an explicit set of `[ui]`/`[capabilities]` settings, writing a candidate first as
    /// `set_instance_identity` does. Absent fields are untouched, numbers are clamped, and an
    /// unknown enum value or provider rejects the whole command.
    fn set_settings(&mut self, patch: SettingsPatch) -> anyhow::Result<Option<WireStatus>> {
        // Quiet drops INFO statuses only, and only for an accessory-bar-only patch; errors
        // still bail loudly. `None` means "succeeded, say nothing": the bar moving is the feedback.
        let quiet = patch.quiet && patch.is_accessory_bar_only();
        let info = |status: WireStatus| if quiet { None } else { Some(status) };
        // This answer is deliberately distinct from "Settings unchanged." below: "no fields"
        // and "values that already match" are different statements, and both are pinned by tests.
        if !patch.any_present() {
            return Ok(info(WireStatus::new("info", "Nothing to update.")));
        }

        let patch = validate_settings_patch(patch, &self.config)?;
        let SettingsDomains {
            behavior,
            display,
            defaults,
            capabilities,
        } = patch.into_domains();
        let show_changes_pane = behavior.show_changes_pane;
        let apply = |config: &mut crate::config::Config| {
            behavior.clone().apply_to(config);
            display.clone().apply_to(config);
            defaults.clone().apply_to(config);
            capabilities.clone().apply_to(config);
        };
        let candidate = self.settings_candidate(apply)?;

        // Idempotent: skip the write and fan-out when nothing changed after clamping; the
        // whole-struct compare cannot go stale as fields are added. Config equality ignores a
        // load-replaced default, so settling one is compared on its own.
        if candidate == self.config
            && candidate.missing_default_provider.as_deref()
                == self.config.missing_default_provider.as_deref()
        {
            return Ok(info(WireStatus::new("info", "Settings unchanged.")));
        }
        let default_changed = candidate.defaults.provider != self.config.defaults.provider
            || candidate.missing_default_provider.as_deref()
                != self.config.missing_default_provider.as_deref();

        // Persist eagerly so a disk failure is reported before the endpoint replies, then adopt
        // the candidate whole: it differs from `self.config` only in the patched fields.
        if let Some(busy) = self.save_settings_candidate(candidate.clone(), "your Preferences")? {
            return Ok(Some(busy));
        }
        self.config = candidate;
        self.follow_changes_pane_visibility(show_changes_pane);
        if default_changed {
            self.reconcile_missing_providers();
        }
        // The Preferences dialog the patch came from shows every value it just
        // wrote, so the answer is kept for the caller and raises no toast.
        Ok(info(
            WireStatus::new(
                "info",
                "Settings updated. Every connected browser picks up the change now; a \
                 running dux TUI applies it after its next config reload or restart.",
            )
            .quiet_web(),
        ))
    }

    /// Flip `defaults.enable_randomized_pet_name_by_default` and persist it; the server reads
    /// and flips the value, so two rapid clicks cancel out. Written lazily.
    fn toggle_randomized_pet_name_default(&mut self) -> WireStatus {
        let next = !self.config.defaults.enable_randomized_pet_name_by_default;
        self.config.defaults.enable_randomized_pet_name_by_default = next;
        self.config_writer.save_lazy(self.config.clone());
        let message = if next {
            "Random pet-name default enabled. New agents start with a random pet name. Change it back in Preferences."
        } else {
            "Random pet-name default disabled. New agents start with an empty name. Change it back in Preferences."
        };
        WireStatus::new("info", message.to_string())
    }

    /// Flip `ui.pr_banner_position` between "top" and "bottom" and persist it; an unknown value
    /// shows at the default, so the banner always visibly moves. Written lazily.
    fn toggle_pr_banner_position(&mut self) -> WireStatus {
        let next = crate::config_effective::effective_pr_banner_position(
            &self.config.ui.pr_banner_position,
        )
        .flipped()
        .as_str();
        self.config.ui.pr_banner_position = next.to_string();
        self.config_writer.save_lazy(self.config.clone());
        // Loud: one band of chrome is a small indicator, and on an agent with
        // no pull request attached nothing moves at all.
        WireStatus::new(
            "info",
            format!("PR banner moved to the {next} of the agent pane."),
        )
    }

    /// Set `ui.agent_sort` to an explicit validated mode and persist it; an unknown value is
    /// rejected because the wire is a trust boundary. `pub` so the TUI's palette can drive it.
    pub fn set_agent_sort(&mut self, sort: &str) -> WireStatus {
        if crate::config_effective::parse_agent_sort(sort).is_none() {
            return WireStatus::new("error", unknown_agent_sort(sort));
        }
        if self.config.ui.agent_sort == sort {
            // Loud: nothing reorders, because the list is already in the order
            // that was asked for, and only this says so.
            return WireStatus::new(
                "info",
                crate::status_text!["Agent sort is already ", q(sort), "."],
            );
        }
        self.config.ui.agent_sort = sort.to_string();
        self.config_writer.save_lazy(self.config.clone());
        // Quiet on the web: the whole left pane reorganises under the cursor,
        // which is big and unmistakable, so no confirmation is owed.
        WireStatus::new(
            "info",
            crate::status_text!["Agent list now sorted by ", q(sort), "."],
        )
        .quiet_web()
    }

    /// Save `[server] tailscale` as `auto`, `yes` or `no`, refusing anything else. Written
    /// lazily: the serve layer has already acted and the saved value only decides the next run.
    ///
    /// # Errors
    ///
    /// Fails when `mode` is not `auto`, `yes` or `no`.
    pub fn set_tailscale_mode(
        &mut self,
        mode: &str,
    ) -> anyhow::Result<crate::config::TailscaleMode> {
        let parsed = crate::config::TailscaleMode::parse(mode).ok_or_else(|| {
            crate::answer::Refused::invalid(
                Some("mode"),
                // quote-ok: a setting value, not a listed kind of name.
                format!("Unknown Tailscale mode \"{mode}\". Expected one of: auto, yes, no."),
            )
        })?;
        if self.config.server.tailscale_mode() != parsed {
            self.config.server.tailscale = parsed.as_str().to_string();
            self.config_writer.save_lazy(self.config.clone());
        }
        Ok(parsed)
    }

    /// Flip `ui.copy_on_select` and persist it, mirroring the web
    /// `toggle-copy-on-select` palette command. Low-stakes preference, lazy write.
    fn toggle_copy_on_select(&mut self) -> WireStatus {
        let next = !self.config.ui.copy_on_select;
        self.config.ui.copy_on_select = next;
        self.config_writer.save_lazy(self.config.clone());
        let message = if next {
            "Copy-on-select enabled. Selecting terminal text now copies it to the clipboard."
        } else {
            "Copy-on-select disabled. Use Ctrl-Shift-c, the right-click menu, or Ctrl-Insert to copy."
        };
        // Turning it off takes a behavior away with nothing on screen to show for it, and the
        // sentence names the other ways to copy, so that arm stays loud.
        quiet_web_when(
            WireStatus::new("info", message.to_string()),
            if next {
                WebScreen::ShowsTheOutcome
            } else {
                WebScreen::LacksTheOutcome
            },
        )
    }

    /// Flip `ui.always_show_tab_strip` and persist it, mirroring the TUI's
    /// `toggle-always-show-tabs` palette command. Low-stakes preference, lazy write.
    fn toggle_always_show_tab_strip(&mut self) -> WireStatus {
        let next = !self.config.ui.always_show_tab_strip;
        self.config.ui.always_show_tab_strip = next;
        self.config_writer.save_lazy(self.config.clone());
        let message = if next {
            "Agent tab strip is now always shown, even with a single tab. Change it back in Preferences."
        } else {
            "Agent tab strip now shows only once an agent has two or more tabs. Change it back in Preferences."
        };
        // Turning it on puts the strip on screen. Turning it off can make the
        // strip vanish, so that arm keeps the sentence that explains why.
        quiet_web_when(
            WireStatus::new("info", message.to_string()),
            if next {
                WebScreen::ShowsTheOutcome
            } else {
                WebScreen::LacksTheOutcome
            },
        )
    }

    /// Flip `ui.tab_reaches_agent` and persist it, mirroring the TUI's
    /// `toggle-tab-to-agent` palette command. Low-stakes preference, lazy write.
    fn toggle_tab_reaches_agent(&mut self) -> WireStatus {
        let next = !self.config.ui.tab_reaches_agent;
        self.config.ui.tab_reaches_agent = next;
        self.config_writer.save_lazy(self.config.clone());
        let message = if next {
            "Tab and Shift-Tab now reach the agent in the terminal app's center pane. The pane chords still move between panes. Change it back in Preferences."
        } else {
            "Tab moves between panes again in the terminal app. Change it back in Preferences."
        };
        WireStatus::new("info", message.to_string())
    }

    /// Flip `ui.github_integration` and persist it. Disabling clears cached statuses and disarms
    /// sync; enabling launches the `gh` host probe and nothing else, whose completion arms the
    /// work. The eager save runs first, so a failed write leaves nothing mutated.
    fn toggle_github_integration(&mut self) -> anyhow::Result<WireCommandOutcome> {
        let next = !self.github_integration_enabled;
        let state = if next { "enabled" } else { "disabled" };
        // Persist a candidate config first; only mutate runtime state + PR sync
        // once the write succeeds.
        let mut candidate = self.config.clone();
        candidate.ui.github_integration = next;
        match self.save_config_waited(candidate, "the GitHub integration switch") {
            crate::engine::WaitedSave::Saved => {}
            crate::engine::WaitedSave::NotSaved(err) => {
                let on = if next { "on" } else { "off" };
                let err = err.trim_end_matches('.');
                return Ok(WireCommandOutcome {
                    not_made: Some(NotMade::Failed),
                    ..WireCommandOutcome::with_status(WireStatus::new(
                        "error",
                        format!(
                            "GitHub integration was not turned {on}: saving to config failed: \
                             {err}. Nothing changed; check that config.toml can be written, \
                             then try again."
                        ),
                    ))
                });
            }
            crate::engine::WaitedSave::InTheWay(refusal) => {
                return Err(BusyRefusal(refusal.to_string()).into());
            }
            crate::engine::WaitedSave::StillWriting(busy) => {
                return Ok(WireCommandOutcome::with_status(WireStatus::from_update(
                    &busy,
                )));
            }
        }
        self.github_integration_enabled = next;
        self.config.ui.github_integration = next;
        if next {
            // Off-to-on: re-ask `gh` which hosts it can serve and do nothing else, or the host
            // policy stays as it was at boot and a newly logged-in enterprise host is invisible.
            self.spawn_gh_status_check();
        } else {
            self.clear_agent_prs();
            self.disarm_pr_sync();
        }
        let detail = if next {
            "dux now syncs pull-request status in the background. Turn it off again in Preferences."
        } else {
            "Background PR syncing stopped and cached statuses cleared. Turn it back on in Preferences."
        };
        Ok(WireCommandOutcome::with_status(WireStatus::new(
            "info",
            format!("GitHub integration {state}. {detail}"),
        )))
    }

    /// Force-kill one running agent's PTY without deleting its session or worktree: drop the
    /// provider, clear resume state, and mark it detached. Unknown session is an error; not
    /// running is an idempotent no-op.
    fn kill_session_pty(&mut self, session_id: &str) -> anyhow::Result<(WireStatus, bool)> {
        let session = self.session_or_unknown(session_id)?.clone();
        // With no tab of the agent running, this stops the agent as its own
        // stop does: none of its tabs returns and no start that waits launches.
        if !self.is_detachable(&session.id) {
            let status = self.detach_agent(&session.id)?;
            return Ok((status, !self.any_tab_active(&session.id)));
        }
        // The teardown (kill the provider, clear every runtime map, detach if last, and stop
        // auto-reopen) is `kill_tab_runtime`, shared with the TUI kill overlay.
        let outcome = self.kill_tab_runtime(session.slot_tab_id().as_str());
        if !outcome.killed {
            // No live PTY, nothing to kill: an idempotent success, so a double-click or a kill
            // racing a natural exit is not an error. The agent is detached iff nothing is live.
            let detached = !self.any_tab_active(&session.id);
            // Loud: the kill did nothing because the state already held, and a
            // row that looks the same cannot tell that from a silent failure.
            return Ok((
                WireStatus::new(
                    "info",
                    crate::status_text!["Agent ", q(session.display_label()), " is not running."],
                ),
                detached,
            ));
        }
        if !outcome.detached {
            // A live sibling tab kept the agent attached: this just closed one
            // tab and the agent stays Active in the sidebar.
            return Ok((
                WireStatus::new(
                    "info",
                    crate::status_text![
                        "Closed a tab for agent ",
                        q(session.display_label()),
                        ". Its other tabs are still running."
                    ],
                ),
                false,
            ));
        }
        Ok((
            WireStatus::new(
                "info",
                crate::status_text![
                    "Closed the last tab for agent ",
                    q(session.display_label()),
                    ". It is now detached. Reconnect it from the agent menu."
                ],
            ),
            true,
        ))
    }

    /// Detach an agent whole: ask every tab's provider to shut down and mark the session
    /// detached, keeping the row and worktree. Answers with a keyed busy from
    /// `begin_detach_session`, whose reaper final replaces it; unknown session is an error.
    fn detach_agent(&mut self, session_id: &str) -> anyhow::Result<WireStatus> {
        match self.begin_detach_session(session_id) {
            crate::engine::DetachSessionOutcome::UnknownSession => {
                Err(crate::engine::unknown_session(session_id))
            }
            // Loud, like the kill's own no-op arm: nothing happened because the state already
            // held, and an unchanged row cannot be told from a silent failure.
            crate::engine::DetachSessionOutcome::NotRunning { label } => Ok(WireStatus::new(
                "info",
                crate::engine::detach_not_running_message(&label),
            )),
            crate::engine::DetachSessionOutcome::StoppedBeforeStart { label } => {
                Ok(WireStatus::new(
                    "info",
                    crate::engine::detach_stopped_before_start_message(&label),
                ))
            }
            crate::engine::DetachSessionOutcome::Started { key, busy, .. } => {
                Ok(WireStatus::keyed(key, "busy", busy))
            }
        }
    }

    /// Put a managed agent's working copy back at the path it already had. Refusals are errors
    /// rather than a quiet no-op, because this is also an HTTP route and a palette command.
    fn recreate_working_copy_wire(
        &mut self,
        session_id: &str,
        tabs: crate::engine::TabsAfterRecreate,
    ) -> anyhow::Result<WireStatus> {
        // An unknown id is a 404, not a refusal about an agent: without this bail it fell
        // through to "dux only recreates a working copy it manages", about an agent not there.
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return Err(crate::engine::unknown_session(session_id));
        }
        let reaction = self.begin_recreate_working_copy(session_id, tabs)?;
        wire_status_from_reaction(&reaction)
            .ok_or_else(|| anyhow::anyhow!("recreating the working copy raised no status"))
    }

    /// Rename an agent through `rename_agent`, the implementation the TUI's dialog calls too, so
    /// the rules, refusals and statuses are one set. The answer is a done final or a keyed busy.
    fn rename_session(
        &mut self,
        session_id: &str,
        title: &str,
        branch: crate::engine::BranchRename,
    ) -> anyhow::Result<WireStatus> {
        let reaction = self.rename_agent(session_id, title, branch)?;
        wire_status_from_reaction(&reaction)
            .ok_or_else(|| anyhow::anyhow!("renaming the agent raised no status"))
    }

    /// The panic button's arm of [`Self::detach_agent`]: end the agent's processes at once and
    /// answer with a final, keyed to whatever spinner it overtook.
    fn force_detach_agent(&mut self, session_id: &str) -> anyhow::Result<WireStatus> {
        match self.force_detach_session(session_id) {
            crate::engine::ForceDetachOutcome::UnknownSession => {
                Err(crate::engine::unknown_session(session_id))
            }
            crate::engine::ForceDetachOutcome::NotRunning { label } => Ok(WireStatus::new(
                "info",
                crate::engine::detach_not_running_message(&label),
            )),
            crate::engine::ForceDetachOutcome::Stopped {
                label,
                stopped,
                clear_key,
            } => {
                let message = crate::status_text![
                    format!(
                        "Stopped {} of agent ",
                        crate::text::count_of(stopped, "tab")
                    ),
                    q(label),
                    " immediately. It is now detached and \
                     stays in Projects; reconnect it from the agent menu."
                ];
                Ok(match clear_key {
                    // Replaces the spinner the overtaken polite detach raised.
                    Some(key) => WireStatus::keyed(key, "info", message),
                    None => WireStatus::new("info", message),
                })
            }
        }
    }

    /// Swap which provider a session uses, validated server-side; the engine half is
    /// `change_agent_provider`. The message names the agent's Reconnect action, as the web has no keys.
    fn change_agent_provider_wire(
        &mut self,
        session_id: &str,
        provider: &str,
    ) -> anyhow::Result<WireStatus> {
        let session = self.session_or_unknown(session_id)?;
        let label = session.display_label();
        let current = session.provider.clone();

        // Validate against the configured provider list, the source `available_providers` is
        // built from, so a forged or stale provider name is rejected with actionable copy.
        if !self.config.providers.commands.contains_key(provider) {
            anyhow::bail!(crate::answer::Refused::prose(
                crate::provider::provider_not_configured(provider)
            ));
        }
        let provider = ProviderKind::new(provider);

        // No-op when the session already uses the chosen provider (mirrors the
        // TUI's `is_current` short-circuit, which knows the display label).
        if provider == current {
            // Loud: the action did nothing because the state already held, and
            // silence there is indistinguishable from a silent error.
            return Ok(WireStatus::new(
                "info",
                crate::status_text![
                    "Agent ",
                    q(label),
                    " already uses ",
                    n(provider.as_str()),
                    ". Pick another provider to swap."
                ],
            ));
        }

        let outcome = self.change_agent_provider(session_id, &provider)?;

        if outcome.running {
            Ok(WireStatus::new(
                "warning",
                crate::status_text![
                    "Worktree ",
                    q(label),
                    " is set to ",
                    n(provider.as_str()),
                    ", but the ",
                    n(outcome.previous.as_str()),
                    " agent is still running. Exit it and reconnect the agent to relaunch with ",
                    n(provider.as_str()),
                    "."
                ],
            ))
        } else {
            let resume_note = if outcome.resume_available {
                " dux will resume its prior session on this worktree."
            } else {
                " This provider hasn't run on this worktree yet, so it'll start a fresh session."
            };
            Ok(WireStatus::new(
                "info",
                crate::status_text![
                    "Worktree ",
                    q(label),
                    " will use ",
                    n(provider.as_str()),
                    format!(
                        " next launch. Reconnect the agent to start it.{}",
                        resume_note
                    )
                ],
            ))
        }
    }

    /// Close a tab and answer with its busy while its program shuts down, else its
    /// confirmation, handing back the whole [`CloseTabOutcome`] so the route can report both.
    fn close_agent_tab_wire(
        &mut self,
        session_id: &str,
        tab_id: &str,
    ) -> anyhow::Result<(WireStatus, CloseTabOutcome)> {
        let outcome = self.close_tab(session_id, tab_id)?;
        self.note_operation(
            None,
            &crate::operations::OperationNotes {
                removed: vec![tab_id.to_string()],
                ..Default::default()
            },
        );
        // Loud: closing a tab deletes it, and a pill leaving a strip is too small to stand in
        // for a destructive act's confirmation. The slot handover is invisible either way.
        let status = match &outcome.closing {
            Some(busy) => WireStatus::from_update(&busy.status()),
            None => WireStatus::new("info", outcome.closed.clone()),
        };
        Ok((status, outcome))
    }

    /// Stop one tab's process and keep the tab, through the teardown every
    /// surface's kill shares. Answers whether the agent detached.
    fn stop_agent_tab_wire(
        &mut self,
        session_id: &str,
        tab_id: &str,
    ) -> anyhow::Result<(WireStatus, bool)> {
        if self.owning_session_for_tab(tab_id).as_deref() != Some(session_id) {
            return Err(crate::engine::unknown_tab(format!(
                "unknown tab: {tab_id} is not a tab of agent {session_id}"
            )));
        }
        let label = self
            .tab_prose_label(SessionIdRef::new(session_id), TabIdRef::new(tab_id))
            .unwrap_or_else(|| tab_id.to_string());
        let outcome = self.kill_tab_runtime(tab_id);
        // Loud in every case: a pill going quiet is too small to stand in for
        // a stop, and a stop that found nothing running looks like a failure.
        let message = if !outcome.killed {
            crate::status_text![
                "The ",
                n(label),
                " tab is not running. It stays stopped, and it does not come back when dux \
                 starts again."
            ]
        } else if outcome.detached {
            crate::status_text![
                "Stopped the ",
                n(label),
                " tab. It was the agent's last running tab, so the agent is detached now; \
                 start it again from its menu."
            ]
        } else {
            crate::status_text![
                "Stopped the ",
                n(label),
                " tab. Its other tabs are still running."
            ]
        };
        let detached = outcome.detached || !self.any_tab_active(session_id);
        Ok((WireStatus::new("info", message), detached))
    }

    /// Make one tab the agent's first tab and confirm it, naming the tab. A small pin moving
    /// is easy to miss, so the move is always said, and so is asking for the tab already first.
    fn make_tab_first_wire(
        &mut self,
        session_id: &str,
        tab_id: &str,
    ) -> anyhow::Result<WireStatus> {
        let sid = SessionIdRef::new(session_id);
        let tab = self
            .tab_prose_label(sid, TabIdRef::new(tab_id))
            .unwrap_or_else(|| tab_id.to_string());
        let agent = self.session_by_id(session_id).map_or_else(
            || session_id.to_string(),
            crate::model::AgentSession::display_label,
        );
        let message = match self.make_tab_first(session_id, tab_id)? {
            crate::engine::MakeTabFirstOutcome::Moved => crate::status_text![
                "The ",
                n(tab),
                " tab is the first tab of ",
                n(agent),
                " now, so it is the one that starts and resumes the agent."
            ],
            crate::engine::MakeTabFirstOutcome::AlreadyFirst => crate::status_text![
                "The ",
                n(tab),
                " tab already is the first tab of ",
                n(agent),
                ", so nothing changed."
            ],
        };
        Ok(WireStatus::new("info", message))
    }

    /// Retarget one tab's provider, validating the choice server-side. The session-slot tab
    /// delegates to the session-level change; an extra tab updates only that tab.
    fn change_tab_provider_wire(
        &mut self,
        session_id: &str,
        tab_id: &str,
        provider: &str,
    ) -> anyhow::Result<WireStatus> {
        // Two adjacent wire path segments: named at the door, before a slot-ness
        // question that would otherwise accept them in either order.
        if self.is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(tab_id)) {
            return self.change_agent_provider_wire(session_id, provider);
        }
        if !self.config.providers.commands.contains_key(provider) {
            anyhow::bail!(crate::answer::Refused::prose(
                crate::provider::provider_not_configured(provider)
            ));
        }
        let provider = ProviderKind::new(provider);
        let outcome = self.change_tab_provider(session_id, tab_id, &provider)?;
        if outcome.running {
            Ok(WireStatus::new(
                "warning",
                crate::status_text![
                    "This tab is set to ",
                    n(provider.as_str()),
                    ", but the ",
                    n(outcome.previous.as_str()),
                    " process is still running. Close and reopen the tab to relaunch with ",
                    n(provider.as_str()),
                    "."
                ],
            ))
        } else {
            Ok(WireStatus::new(
                "info",
                crate::status_text![
                    "This tab will use ",
                    n(provider.as_str()),
                    " on its next launch (it starts fresh)."
                ],
            ))
        }
    }

    /// Reconnect an agent's provider. Normal resumes per `tab_resume_decision` and refuses while
    /// one is connected; force tears the running provider down and starts fresh with no resume
    /// args. The web sources no PTY size, so it uses `(24, 80)` and reattaches through subscribe.
    fn reconnect_session(
        &mut self,
        session_id: &str,
        mode: crate::engine::ReconnectMode,
    ) -> anyhow::Result<Option<WireStatus>> {
        // The guards, resume decision, message and pre-dispatch mutations are `reconnect_plan`,
        // shared with the TUI; the web uses the subscribe-launch default size `(24, 80)`.
        let (request, busy) = match self.reconnect_plan(session_id, mode, (24, 80))? {
            crate::engine::ReconnectPlan::AlreadyConnected { message } => {
                return Ok(Some(WireStatus::new("info", message)));
            }
            // The TUI surfaces this as a status error; the web surfaces it as a 400, since its
            // route maps `Err` to a bad-request body.
            crate::engine::ReconnectPlan::WorktreeMissing { message } => {
                anyhow::bail!(message);
            }
            crate::engine::ReconnectPlan::Launch {
                request,
                busy_message,
                ..
            } => (request, busy_message),
        };
        let reaction = self.apply(Command::DispatchAgentLaunch { request })?;
        // `DispatchAgentLaunch` returns a view `wire_status_from_reaction` does not surface: show
        // the busy when launched, else the view's own status (e.g. "already launching").
        match reaction {
            EventReaction::DispatchAgentLaunchView(view) => {
                if view.launched {
                    // Mint the web reconnect op whose id correlates this busy to the final
                    // resolved in `drive_web_launch_followup`, stashed by session id.
                    let op = crate::engine::status_op(busy)
                        .resolve_in_handler(|o: &crate::engine::LaunchOutcome| {
                            crate::engine::launch_outcome_final(o)
                        })
                        .with_scope(self.current_origin.clone());
                    let pending = WireStatus::from_update(&self.begin_status_op(&op));
                    self.pending_web_launch_ops
                        .insert(session_id.to_string(), op);
                    Ok(Some(pending))
                } else if view.failed {
                    Err(crate::answer::Failed(anyhow::anyhow!(
                        "{}",
                        view.status.map_or_else(
                            || "The agent could not be launched.".to_string(),
                            |status| status.message,
                        )
                    ))
                    .into())
                } else {
                    Ok(view.status.as_ref().map(WireStatus::from_update))
                }
            }
            other => Ok(wire_status_from_reaction(&other)),
        }
    }

    /// Re-run the agent's project startup command in its worktree, off-thread under a keyed busy
    /// replaced by the same-key final. An unknown session or project, or no startup command, is
    /// an error.
    fn rerun_startup_command(&mut self, session_id: &str) -> anyhow::Result<WireStatus> {
        let session = self.session_or_unknown(session_id)?.clone();
        // A startup command is a project's worktree-provisioning step, so a standalone agent has
        // neither; refused with that shape rather than "could not find the project".
        let worktree = self.branch_git_workspace(
            session_id,
            "run a startup command for",
            "A startup command provisions a new worktree, and this agent runs in a folder that already exists. Add its folder as a project if you want dux to provision worktrees for it.",
        )?;
        let project_id = worktree.project_id.to_string();
        let managed = crate::startup::StartupWorktree::from(worktree);
        let project = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Could not find the selected agent's project."))?;
        let command = project
            .startup_command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                crate::answer::Refused::status(crate::status_text![
                    "Project ",
                    q(&project.name),
                    " does not have a startup command."
                ])
            })?;

        // Resolved before the claim, so a refusal leaves nothing claimed.
        let env = crate::engine::resolve_env_or_refuse(
            &self.config.env,
            crate::engine::EnvOverlay::Project {
                name: &project.name,
                env: &project.env,
            },
            "rerun the startup command",
        )?;
        let claim = self
            .claim_startup_rerun(session_id, &session.display_label(), &managed.worktree_path)
            .map_err(crate::answer::Refused::status)?;
        let paths = self.paths.clone();
        let terminal = self.config.startup_command_terminal.clone();
        let branch = managed.branch_name.clone();
        let success_name = project.name.clone();
        let failure_name = project.name.clone();
        let op = crate::engine::status_op(crate::status_text![
            "Rerunning startup command for agent ",
            q(branch),
            "..."
        ])
        .on_success(move |(): &()| {
            crate::engine::Final::info(crate::status_text![
                "Startup command completed for project ",
                q(success_name),
                ". Open the agent's startup command logs to view the latest run."
            ])
        })
        .on_failure(move |failed: &crate::startup::StartupRunFailed| {
            // A run that kept no log says it all in its own sentence.
            if !failed.log_kept {
                return crate::engine::Final::error(failed.said.clone());
            }
            // STICKY: provisioning stopped part-way, so the worktree is in an unknown state and
            // the message sends the user to the logs.
            crate::engine::Final::error(crate::status_text![
                "Startup command failed for project ",
                q(failure_name),
                ": ",
                failed.said.clone(),
                ". Open the startup command logs for details."
            ])
            .sticky()
        });
        let run = crate::startup::StartupCommandRun {
            project,
            session,
            worktree: managed,
            command,
            terminal,
            env,
        };
        let reaction = self.spawn_status_op(op, move || {
            let crate::engine::StartupRerunClaim {
                run: run_claim,
                hold,
            } = claim;
            let _hold = hold;
            crate::startup::run_claimed_startup_command(&paths, run, run_claim).ended()
        });
        // `spawn_status_op` returns the pending busy as a status; surface it so the originating
        // client shows the spinner, which the same-key final replaces when the run ends.
        Ok(wire_status_from_reaction(&reaction).unwrap_or_else(|| {
            WireStatus::new(
                "info",
                crate::status_text!["Rerunning startup command for agent ", q(branch), "..."],
            )
        }))
    }

    /// Switch a project's source checkout back to its default branch, through the TUI's two-worker
    /// chain rather than inline: `git switch` can block on `index.lock`, and this thread also
    /// drives every push and PTY route. Returns the busy; the real outcome arrives as an async status.
    fn checkout_project_default_branch(&mut self, project_id: &str) -> anyhow::Result<WireStatus> {
        // Mirror the TUI's `checkout_selected_project_default_branch` guards:
        // resolve the project and refuse when its checkout path is missing.
        let project = self.project_or_unknown(project_id)?.clone();
        if project.path_missing {
            anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "Cannot check out default branch: path not found for ",
                q(&project.name)
            ]));
        }
        // One at a time per repository, whichever surface asked first.
        if let Err(refusal) = self.begin_project_folder_action(
            &project.path,
            &project.name,
            crate::engine::ProjectFolderAction::CheckoutDefaultBranch,
        ) {
            self.declined = Some(NotMade::InTheWay);
            return Ok(WireStatus::from_update(&refusal));
        }

        // Spawn worker 1 exactly as the TUI does, with the same busy message.
        let busy = crate::status_text![
            "Checking the default branch for project ",
            q(project.name),
            "..."
        ];
        // Mint a status op whose id correlates the busy to its final; the resolver re-emits the
        // same message for every terminal outcome of the chain.
        let project_name = project.name.clone();
        let op = crate::engine::status_op(busy).resolve_in_handler(
            move |o: &crate::engine::WebCheckoutOutcome| {
                checkout_default_branch_final(&project_name, o)
            },
        );
        let op = op.with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        self.pending_web_checkout_ops.insert(op_id.clone(), op);
        let worker_tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            // Guarantee the op resolves even if the job panics: the busy is already on screen,
            // and a panic would otherwise leave a spinner nothing will ever answer.
            let tx_panic = worker_tx.clone();
            let project_panic = project.clone();
            let op_id_panic = op_id.clone();
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::project_browser::run_checkout_project_default_branch_inspection_job(
                    project,
                    &worker_tx,
                    Some(op_id),
                );
            }))
            .is_err()
            {
                let _ = tx_panic.send(
                    crate::worker::WorkerEvent::CheckoutProjectDefaultBranchInspected {
                        project: project_panic,
                        result: Err("the default-branch inspection worker panicked".to_string()),
                        status_op_id: Some(op_id_panic),
                    },
                );
            }
        });
        Ok(pending)
    }

    /// Check out the repo's default branch first, then add it as a project. The path is
    /// re-validated server-side: it must be a repo whose default is known and differs from the
    /// current branch. The `git switch` runs off-thread, so this returns the busy.
    fn add_project_checkout_default(
        &mut self,
        path: &str,
        name: String,
        checked: Option<crate::route_checks::CheckoutDefaultChecked>,
    ) -> anyhow::Result<WireStatus> {
        let checked = match checked {
            Some(checked) => {
                self.refuse_registered(&checked.validated)?;
                checked
            }
            None => crate::route_checks::check_add_project_checkout_default(
                path,
                &self.project_paths(),
            )?,
        };
        let crate::route_checks::CheckoutDefaultChecked {
            validated,
            branch,
            default_branch,
        } = checked;
        let leading_branch = crate::add_project_plan::project_base_at_add(
            branch.as_deref(),
            Some(&default_branch),
            crate::add_project_plan::DefaultCheckout::CheckOutDefault,
        )
        .into_branch();
        let path_str = validated.to_string_lossy().to_string();
        let action = NonDefaultBranchAction::AddProject {
            path: path_str.clone(),
            name,
            leading_branch,
        };
        // Mirror the TUI's `dispatch_non_default_branch_checkout` busy copy
        // (reason "before adding the project").
        let busy = crate::status_text![
            "Checking out ",
            q(default_branch),
            " in ",
            n(path_str),
            " before adding the project..."
        ];
        // The success final is resolved in `drive_add_project_followup` and the switch failure in
        // `process_worker_event`; both share this op id, so the busy is replaced, not stranded.
        let op = crate::engine::status_op(busy).resolve_in_handler(
            move |o: &crate::engine::WebAddProjectOutcome| add_project_final(o),
        );
        let op = op.with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        self.pending_web_add_project_ops.insert(op_id.clone(), op);
        let worker_tx = self.worker_tx.clone();
        let guard = self.checkout_move_guard();
        std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            // Guarantee the op resolves even if the job panics; see the sibling
            // initial-commit spawn for the same reasoning.
            let tx_panic = worker_tx.clone();
            let action_panic = action.clone();
            let branch_panic = default_branch.clone();
            let op_id_panic = op_id.clone();
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::project_browser::run_add_project_checkout_job(
                    action,
                    default_branch,
                    &worker_tx,
                    Some(op_id),
                    &guard,
                );
            }))
            .is_err()
            {
                let _ = tx_panic.send(
                    crate::worker::WorkerEvent::NonDefaultBranchCheckoutCompleted {
                        action: action_panic,
                        target_branch: branch_panic,
                        result: Err("the branch-checkout worker panicked".to_string()),
                        status_op_id: Some(op_id_panic),
                    },
                );
            }
        });
        Ok(pending)
    }

    /// Create an empty initial commit for an unborn repo, then register it. Borrows the
    /// checkout-add worker chain but serializes per repo path through `InFlightKey::InitialCommit`,
    /// since an empty-commit bootstrap could otherwise double-append.
    fn add_project_create_initial_commit(
        &mut self,
        path: &str,
        name: String,
        checked: Option<crate::route_checks::InitialCommitChecked>,
    ) -> anyhow::Result<Option<WireStatus>> {
        let checked = match checked {
            Some(checked) => {
                self.refuse_registered(checked.validated())?;
                checked
            }
            None => crate::route_checks::check_add_project_create_initial_commit(
                path,
                &self.project_paths(),
            )?,
        };
        let (validated, branch, leading_branch) = match checked {
            crate::route_checks::InitialCommitChecked::Unborn {
                validated,
                branch,
                leading_branch,
            } => (validated, branch, leading_branch),
            crate::route_checks::InitialCommitChecked::Born(plain) => {
                // A commit has landed since the client looked, so register through the normal add
                // path, mapping the reaction as the plain `AddProject` handler does.
                let path_str = plain.validated.to_string_lossy().to_string();
                let cmd = self.wire_to_command(WireCommand::AddProject {
                    path: path_str,
                    name,
                    checked: Some(plain),
                })?;
                let reaction = self.apply(cmd)?;
                return Ok(added_project_status(&reaction));
            }
        };
        let path_str = validated.to_string_lossy().to_string();
        // Serialize per repo path: reject a second concurrent request rather than let two
        // workers both bootstrap. Cleared on completion (and on a worker panic, below).
        if let Some(refused) = self.clone_running_refusal(std::path::Path::new(&path_str)) {
            return Err(refused.into());
        }
        if !self.mark_in_flight(crate::engine::InFlightKey::InitialCommit(path_str.clone())) {
            anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "An initial commit is already being created for ",
                q(&path_str),
                ". Please wait for it to finish."
            ]));
        }
        let add = crate::worker::InitialCommitAdd {
            path: path_str.clone(),
            name,
            branch,
            leading_branch,
            initialized_repo: false,
            seeded_gitignore: false,
            seed_warning: None,
        };
        let busy = crate::status_text![
            "Creating an initial commit in ",
            n(path_str),
            " before adding the project..."
        ];
        // Success resolves in `drive_add_project_followup` after the inline add; failure in
        // `process_worker_event`. Both share this op id, so the busy is replaced, not stranded.
        let op = crate::engine::status_op(busy).resolve_in_handler(
            move |o: &crate::engine::WebAddProjectOutcome| {
                use crate::engine::{Final, WebAddProjectOutcome};
                match o {
                    WebAddProjectOutcome::Added { status_message } => {
                        Final::info(status_message.clone())
                    }
                    WebAddProjectOutcome::AddFailed { message } => Final::error(message.clone()),
                    // This flow never switches branches, so `SwitchFailed` cannot be produced
                    // for it, but the shared op type keeps the match total.
                    WebAddProjectOutcome::SwitchFailed { repo_path, .. } => {
                        Final::error(crate::status_text![
                            "Couldn't add the project at ",
                            n(repo_path),
                            " after creating the initial commit."
                        ])
                    }
                }
            },
        );
        let op = op.with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        self.pending_web_add_project_ops.insert(op_id.clone(), op);
        let worker_tx = self.worker_tx.clone();
        #[cfg(any(test, feature = "test-support"))]
        let admitted = crate::test_scratch::admit_background_git(
            std::path::Path::new(&path_str),
            "an initial-commit job",
        );
        std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            #[cfg(any(test, feature = "test-support"))]
            let _admitted = admitted;
            // Guarantee the in-flight gate clears and the op resolves even if the
            // job panics; otherwise the gate would strand the repo path forever.
            let tx_panic = worker_tx.clone();
            let add_panic = add.clone();
            let op_id_panic = op_id.clone();
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::project_browser::run_create_initial_commit_job(add, &worker_tx, Some(op_id));
            }))
            .is_err()
            {
                let _ = tx_panic.send(crate::worker::WorkerEvent::InitialCommitCreated {
                    add: add_panic,
                    result: Err("the initial-commit worker panicked".to_string().into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
        Ok(Some(pending))
    }

    /// Initialize a plain folder as a git repo, seed a starter `.gitignore`, create an initial
    /// commit, then register it. Reuses `InFlightKey::InitialCommit`, so init-and-commit and
    /// commit-only on one path cannot race.
    fn add_project_init_repo(
        &mut self,
        path: &str,
        name: String,
        checked: Option<std::path::PathBuf>,
    ) -> anyhow::Result<WireStatus> {
        let validated = match checked {
            Some(validated) => {
                self.refuse_registered(&validated)?;
                validated
            }
            None => crate::route_checks::check_add_project_init_repo(path, &self.project_paths())?,
        };
        let path_str = validated.to_string_lossy().to_string();
        // Serialize per path, init or commit-only: reject a second concurrent bootstrap rather
        // than let two workers race. Cleared on completion (and on a worker panic, below).
        if let Some(refused) = self.clone_running_refusal(std::path::Path::new(&path_str)) {
            return Err(refused.into());
        }
        if !self.mark_in_flight(crate::engine::InFlightKey::InitialCommit(path_str.clone())) {
            anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "A repository is already being initialized in ",
                q(&path_str),
                ". Please wait for it to finish."
            ]));
        }
        let add = crate::worker::InitialCommitAdd {
            path: path_str.clone(),
            name,
            // The worker resolves the real branch after the commit lands; these
            // placeholders are rewritten by `init_repo_and_commit`.
            branch: String::new(),
            leading_branch: String::new(),
            initialized_repo: false,
            seeded_gitignore: false,
            seed_warning: None,
        };
        let busy = crate::status_text![
            "Initializing a git repository in ",
            n(path_str),
            " before adding the project..."
        ];
        let op = crate::engine::status_op(busy).resolve_in_handler(
            move |o: &crate::engine::WebAddProjectOutcome| {
                use crate::engine::{Final, WebAddProjectOutcome};
                match o {
                    WebAddProjectOutcome::Added { status_message } => {
                        Final::info(status_message.clone())
                    }
                    WebAddProjectOutcome::AddFailed { message } => Final::error(message.clone()),
                    // This flow never switches branches; the op type is shared
                    // with the checkout-add flow, so the match must stay total.
                    WebAddProjectOutcome::SwitchFailed { repo_path, .. } => {
                        Final::error(crate::status_text![
                            "Couldn't add the project at ",
                            n(repo_path),
                            " after initializing the repository."
                        ])
                    }
                }
            },
        );
        let op = op.with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        self.pending_web_add_project_ops.insert(op_id.clone(), op);
        let worker_tx = self.worker_tx.clone();
        #[cfg(any(test, feature = "test-support"))]
        let admitted = crate::test_scratch::admit_background_git(
            std::path::Path::new(&path_str),
            "a repository-initialization job",
        );
        std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            #[cfg(any(test, feature = "test-support"))]
            let _admitted = admitted;
            // Guarantee the in-flight gate clears and the op resolves even if
            // the job panics.
            let tx_panic = worker_tx.clone();
            let add_panic = add.clone();
            let op_id_panic = op_id.clone();
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::project_browser::run_init_repo_job(add, &worker_tx, Some(op_id));
            }))
            .is_err()
            {
                let _ = tx_panic.send(crate::worker::WorkerEvent::InitialCommitCreated {
                    add: add_panic,
                    result: Err("the repository-initialization worker panicked"
                        .to_string()
                        .into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
        Ok(pending)
    }

    /// Resolve a GitHub PR and create an agent on its head branch. The web sends the name upfront,
    /// so it travels through the shared lookup worker and this returns a busy; the create worker
    /// does the `git fetch` and `worktree add` later, so nothing here touches the working tree.
    fn create_agent_from_pr(
        &mut self,
        project_id: &str,
        pr: &str,
        name: &str,
        review_copy: crate::worker::ReviewCopyConsent,
        ask_id: Option<String>,
    ) -> anyhow::Result<WireStatus> {
        // Mirror the TUI's gate: the PR flow needs GitHub integration and an installed,
        // authenticated `gh`. The dialog hides it, but a raw or stale client must still be refused.
        if !self.pr_agent_command_available() {
            anyhow::bail!(
                "GitHub PR agent creation requires GitHub integration and an authenticated gh CLI."
            );
        }
        let project = self.project_or_unknown(project_id)?.clone();
        // Mirror the TUI's path-missing guard before dispatching the lookup.
        if project.path_missing {
            anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "Cannot create an agent from a PR: path not found for ",
                q(&project.name)
            ]));
        }

        // Parse the PR reference up front so garbage fails synchronously; the shared worker
        // re-parses it against the live remote, which owns host and owner/repo. An empty `pr` is
        // caught here.
        if pr.trim().is_empty() {
            anyhow::bail!("Enter a GitHub PR URL or PR number.");
        }

        // Validate the name with the same backstop as a plain create; an empty name is allowed
        // and falls back to the PR head branch, so it travels as `None`.
        let trimmed = name.trim();
        let custom_name = if trimmed.is_empty() {
            None
        } else {
            if !crate::git::is_valid_agent_name(trimmed) {
                return Err(
                    crate::answer::Refused::prose(crate::git::invalid_agent_name_refusal(trimmed))
                        .into(),
                );
            }
            Some(trimmed.to_string())
        };

        // Spawn the shared lookup worker, with `None` for the name as the TUI does, and the
        // same busy copy.
        let busy = crate::status_text!["Resolving PR for project ", q(project.name), "..."];
        // On success the lookup hands off to the create dispatch, whose busy takes over, so this
        // op clears with no message; on failure it resolves to the keyed error.
        let op = crate::engine::status_op(busy).resolve_in_handler(
            move |o: &crate::engine::WebPrLookupOutcome| {
                use crate::engine::{Final, WebPrLookupOutcome};
                match o {
                    WebPrLookupOutcome::HandedOff => Final::clear(),
                    WebPrLookupOutcome::Failed { message } => Final::error(message.clone()),
                }
            },
        );
        let op = op.with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        self.pending_web_pr_lookup_ops.insert(op_id.clone(), op);
        let raw_input = pr.to_string();
        let worker_tx = self.worker_tx.clone();
        let policy = self.github_host_policy();
        let program = self.gh_probe.program.clone();
        std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            // Guarantee the op resolves even if the job panics; see the sibling
            // initial-commit spawn for the same reasoning.
            let tx_panic = worker_tx.clone();
            let op_id_panic = op_id.clone();
            if std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::gh::run_pull_request_lookup_job(
                    project,
                    &raw_input,
                    custom_name,
                    review_copy,
                    ask_id,
                    &worker_tx,
                    Some(op_id),
                    &policy,
                    program.as_os_str(),
                );
            }))
            .is_err()
            {
                let _ = tx_panic.send(crate::worker::WorkerEvent::PullRequestResolved {
                    result: Err("the pull-request lookup worker panicked".into()),
                    status_op_id: Some(op_id_panic),
                });
            }
        });
        Ok(pending)
    }

    /// The refusal of a pull request lookup whose head branch is not a usable agent
    /// name, with the lookup's spinner cleared and its record finished.
    fn refuse_unusable_head_branch(
        &mut self,
        pr: &crate::worker::ResolvedPullRequest,
        status_op_id: Option<&str>,
    ) -> WebFollowupStatuses {
        let refusal = WireStatus::new(
            "error",
            crate::status_text![
                "PR ",
                n(format!("#{}", pr.number)),
                " has head branch ",
                q(pr.head_ref_name),
                ", which is not a usable agent \
                 name. Create the agent again and type a name for it. ",
                crate::git::AGENT_NAME_RULE
            ],
        );
        let followup = self.keyed_to_pr_lookup(status_op_id, vec![refusal]);
        if let Some(lookup) = status_op_id {
            self.finish_pr_lookup_operation(lookup, followup.statuses.first());
        }
        followup
    }

    /// `statuses`, saying why a create from a pull request never started,
    /// carried under the key of the lookup `status_op_id` and to the connection
    /// that asked, as the lookup's own failure is; that lookup's busy is
    /// replaced by the first unkeyed error among them, or cleared when there is
    /// none. With no lookup pending they go as they are.
    fn keyed_to_pr_lookup(
        &mut self,
        status_op_id: Option<&str>,
        mut statuses: Vec<WireStatus>,
    ) -> WebFollowupStatuses {
        let Some(op) = status_op_id.and_then(|id| self.pending_web_pr_lookup_ops.remove(id)) else {
            return WebFollowupStatuses {
                statuses,
                clear_keys: Vec::new(),
            };
        };
        let failure = statuses
            .iter_mut()
            .find(|status| status.key.is_none() && status.tone == "error");
        let clear_keys = match failure {
            Some(failure) => {
                failure.key = Some(op.id().to_string());
                failure.scope = op.scope().clone();
                Vec::new()
            }
            None => match op
                .resolve(&crate::engine::WebPrLookupOutcome::HandedOff)
                .into_reaction()
            {
                EventReaction::ClearStatus(key) => vec![key],
                _ => Vec::new(),
            },
        };
        WebFollowupStatuses {
            statuses,
            clear_keys,
        }
    }

    /// Drive a PR-lookup follow-up: when the shared lookup resolves a PR, build the create request
    /// from the name the web already sent and dispatch it, where the TUI would open a name prompt.
    /// A lookup failure produces an error status; other reactions return `[]`.
    pub fn drive_pr_lookup_followup(&mut self, reaction: &EventReaction) -> WebFollowupStatuses {
        match reaction {
            EventReaction::OpenNewAgentPromptForPr { pr, status_op_id } => {
                let pr = pr.as_ref();
                // Seed the head branch as the name when no custom name was sent. Refuse a head
                // branch that is not a valid name rather than sanitise: a name dux invented
                // cannot be predicted, and it becomes a branch and a directory on disk.
                let custom_name = match &pr.custom_name {
                    Some(name) => Some(name.clone()),
                    None if crate::git::is_valid_agent_name(&pr.head_ref_name) => {
                        Some(pr.head_ref_name.clone())
                    }
                    None => {
                        return self.refuse_unusable_head_branch(pr, status_op_id.as_deref());
                    }
                };
                let resolved_name = custom_name.clone().unwrap_or_default();
                // Busy copy mirrors the TUI's PR create message (sessions.rs
                // NameNewAgent confirm, PullRequest arm).
                let busy_message = crate::status_text![
                    "Creating a new agent worktree ",
                    q(resolved_name),
                    " from PR ",
                    n(format!("#{}", pr.number)),
                    " for project ",
                    q(pr.project.name),
                    " and launching a fresh session..."
                ];
                let request = CreateAgentRequest::PullRequest {
                    project: pr.project.clone(),
                    host: pr.host.clone(),
                    owner_repo: pr.owner_repo.clone(),
                    number: pr.number,
                    title: pr.title.clone(),
                    state: pr.state.clone(),
                    head_branch: pr.head_ref_name.clone(),
                    custom_name,
                    use_existing_branch: false,
                    review_copy: pr.review_copy.clone(),
                    ask_id: pr.ask_id.clone(),
                    agents: Vec::new(),
                    cloned: None,
                };
                // The nested create mints its busy from `current_origin`, reset to `All` by now,
                // so restore the PR-lookup op's captured scope and then set it back.
                let origin = status_op_id
                    .as_ref()
                    .and_then(|id| self.pending_web_pr_lookup_ops.get(id))
                    .map_or(crate::statusline::StatusScope::All, |op| op.scope().clone());
                self.current_origin = origin;
                self.last_created_op_id = None;
                let statuses = match self.apply(Command::DispatchCreateAgentRequest {
                    request: Box::new(request),
                    busy_message: busy_message.clone(),
                    term_size: (80, 24),
                }) {
                    Ok(reaction) => wire_statuses_from_reaction(&reaction),
                    Err(e) => vec![WireStatus::new(
                        "error",
                        crate::status_text![
                            "Failed to create an agent from PR ",
                            n(format!("#{}", pr.number)),
                            format!(": {:#}", e)
                        ],
                    )],
                };
                self.current_origin = crate::statusline::StatusScope::All;
                // A record following the lookup follows the create it handed off
                // to, or ends on the status saying why no create started, which
                // goes under the lookup's key to whoever asked.
                if let Some(create) = self.last_created_op_id.take() {
                    if let Some(lookup) = status_op_id {
                        self.operations.hand_off(lookup, &create);
                    }
                } else {
                    let followup = self.keyed_to_pr_lookup(status_op_id.as_deref(), statuses);
                    if let Some(lookup) = status_op_id {
                        self.finish_pr_lookup_operation(lookup, followup.statuses.first());
                    }
                    return followup;
                }
                // Resolve the PR-lookup op to a clear so the `Resolving PR…` spinner is
                // dismissed, not stranded, even when the create dispatch errors and opened no busy.
                let mut clear_keys = Vec::new();
                if let Some(id) = status_op_id
                    && let Some(op) = self.pending_web_pr_lookup_ops.remove(id)
                {
                    let resolved = op.resolve(&crate::engine::WebPrLookupOutcome::HandedOff);
                    if let EventReaction::ClearStatus(key) = resolved.into_reaction() {
                        clear_keys.push(key);
                    }
                }
                WebFollowupStatuses {
                    statuses,
                    clear_keys,
                }
            }
            _ => WebFollowupStatuses::default(),
        }
    }

    /// Drive a clone that is ready to become a project: finish it, returning the statuses to
    /// broadcast and the clone's key to dismiss once the create took over.
    pub fn drive_clone_followup(&mut self, reaction: &EventReaction) -> WebFollowupStatuses {
        let EventReaction::AddProjectAfterClone(done) = reaction else {
            return WebFollowupStatuses::default();
        };
        let finished = self.finish_clone(done);
        WebFollowupStatuses {
            statuses: wire_statuses_from_reaction(&finished),
            clear_keys: cleared_keys(&finished),
        }
    }

    /// Drive an add-project follow-up: on a completed `git switch`, apply the add inline so the
    /// project is in memory for the same `ViewModel` push, returning the combined status. A switch
    /// failure is an error status; other reactions return `[]`.
    pub fn drive_add_project_followup(&mut self, reaction: &EventReaction) -> Vec<WireStatus> {
        match reaction {
            EventReaction::AddProjectAfterBranchCheckout {
                path,
                name,
                target_branch,
                leading_branch,
                status_op_id,
            } => {
                let display_name = display_project_name(name, path);
                let status_message = crate::status_text![
                    "Checked out ",
                    q(target_branch),
                    " and added project ",
                    q(display_name),
                    " to the workspace."
                ];
                let add_failed_prefix = crate::status_text![
                    "Checked out ",
                    q(target_branch),
                    " but couldn't add the project"
                ];
                self.finish_web_project_add(WebProjectAdd {
                    path,
                    display_name,
                    current_branch: target_branch,
                    leading_branch,
                    status_message,
                    add_failed_prefix: &add_failed_prefix,
                    status_op_id,
                })
            }
            EventReaction::AddProjectAfterInitialCommit {
                path,
                name,
                branch,
                leading_branch,
                initialized_repo,
                seeded_gitignore,
                seed_warning,
                status_op_id,
            } => {
                let display_name = display_project_name(name, path);
                let status_message = if *initialized_repo && *seeded_gitignore {
                    crate::status_text![
                        "Initialized a git repository, seeded a starter .gitignore, created an initial commit, and added project ",
                        q(display_name),
                        " to the workspace."
                    ]
                } else if *initialized_repo {
                    crate::status_text![
                        "Initialized a git repository, created an initial commit, and added project ",
                        q(display_name),
                        " to the workspace."
                    ]
                } else {
                    crate::status_text![
                        "Created an initial commit and added project ",
                        q(display_name),
                        " to the workspace."
                    ]
                };
                let add_failed_prefix = if *initialized_repo {
                    "Initialized the repository but couldn't add the project"
                } else {
                    "Created the initial commit but couldn't add the project"
                };
                let mut statuses = self.finish_web_project_add(WebProjectAdd {
                    path,
                    display_name,
                    current_branch: branch,
                    leading_branch,
                    status_message,
                    add_failed_prefix,
                    status_op_id,
                });
                // A non-fatal seed failure rides alongside the final as its own
                // persistent warning toast so the user can still act on it.
                if let Some(warning) = seed_warning {
                    statuses.push(WireStatus::new("warning", warning.clone()));
                }
                statuses
            }
            _ => vec![],
        }
    }

    /// Shared tail of the add-project followups: add the project and resolve the keyed op, with a
    /// named-field struct so the two adjacent branch strings cannot be transposed.
    fn finish_web_project_add(&mut self, args: WebProjectAdd<'_>) -> Vec<WireStatus> {
        let WebProjectAdd {
            path,
            display_name,
            current_branch,
            leading_branch,
            status_message,
            add_failed_prefix,
            status_op_id,
        } = args;
        // The inline persist can mint a status from `current_origin`, so the
        // add runs under the op's captured scope.
        let origin = status_op_id
            .as_ref()
            .and_then(|id| self.pending_web_add_project_ops.get(id))
            .map_or(crate::statusline::StatusScope::All, |op| op.scope().clone());
        // The persist this add dispatches is the op's own command, so a config
        // reload that puts it off records the op whose record it ends.
        let caller_in_dispatch = self.operation_in_dispatch.clone();
        if let Some(id) = status_op_id {
            self.operation_in_dispatch = Some(id.clone());
        }
        let deferred_before = self.deferred_operations.len();
        let added = self.add_project_without_op(
            ProjectAdd {
                path,
                display_name: display_name.clone(),
                current_branch,
                leading_branch,
                status_message: status_message.clone(),
                add_failed_prefix,
            },
            origin,
            status_op_id.as_deref(),
        );
        self.operation_in_dispatch = caller_in_dispatch;
        let deferred = status_op_id.as_ref().is_some_and(|id| {
            self.deferred_operations[deferred_before..]
                .iter()
                .any(|deferred| deferred.as_deref() == Some(id.as_str()))
        });

        // The engine put the command off behind a config reload: the add has not
        // run, and the reload's drain runs it and resolves the op, which stays
        // pending meanwhile, so nothing is settled while it waits.
        if deferred {
            return Vec::new();
        }
        // Resolve the add-project op against the same outcome the statuses carry, so the final
        // replaces the busy; with no op registered, fall back to the statuses.
        if let Some(id) = status_op_id
            && let Some(op) = self.pending_web_add_project_ops.remove(id)
        {
            // No project says the add did not run: a save still being written
            // answers the added view beside its busy, so the only way here is a
            // reaction that registered nothing.
            let resolved = match &added.added {
                Some((_, success_message)) => {
                    op.resolve(&crate::engine::WebAddProjectOutcome::Added {
                        status_message: success_message.clone(),
                    })
                }
                // Surface the same failure text the unkeyed statuses would have shown (the
                // engine's rolled-back error or the apply error), now keyed to replace the busy.
                None => op.resolve(&crate::engine::WebAddProjectOutcome::AddFailed {
                    message: added.failure(&status_message),
                }),
            };
            // The add-project op always resolves to a message, never a clear, so its reaction is
            // a keyed status that `wire_statuses_from_reaction` renders directly. A project add
            // whose config write is still running reports under a key of its own, so that
            // progress status is kept beside the final rather than replaced by it.
            let mut resolved = wire_statuses_from_reaction(&resolved.into_reaction());
            let mut statuses: Vec<WireStatus> = added.statuses;
            statuses.retain(|status| status.tone == "busy");
            statuses.append(&mut resolved);
            return statuses;
        }
        added.statuses
    }

    /// Register a repository git work has prepared as a project, with no operation of its own:
    /// build the `Project` and apply the inline add under `origin`. A created project is noted on
    /// the operation record waiting on `note_key`.
    pub(crate) fn add_project_without_op(
        &mut self,
        args: ProjectAdd<'_>,
        origin: crate::statusline::StatusScope,
        note_key: Option<&str>,
    ) -> ProjectAddResult {
        let ProjectAdd {
            path,
            display_name,
            current_branch,
            leading_branch,
            status_message,
            add_failed_prefix,
        } = args;
        let project = Project {
            id: uuid::Uuid::new_v4().to_string(),
            name: display_name,
            path: path.to_string(),
            explicit_default_provider: None,
            default_provider: self.config.default_provider(),
            leading_branch: Some(leading_branch.to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: current_branch.to_string(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: Some(chrono::Utc::now()),
        };
        // The add is inline: it writes config.toml with SQLite rollback and returns the real
        // outcome now, so inspect the reaction rather than reporting an optimistic success.
        self.current_origin = origin;
        // What was there before, so an add that found its project already
        // registered (a race into the dedup) is not reported as creating it.
        let existing: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
        // The engine's added outcome carries the authoritative message, which is the dedup
        // chokepoint's honest "already in the workspace" text, not this caller's narrative.
        let mut added = None;
        let statuses = match self.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Add {
                project: Box::new(project),
                status_message,
            }),
            status_op_id: None,
        }) {
            Ok(reaction) => match added_project(&reaction) {
                Some((project_id, engine_message)) => {
                    if let Some(key) = note_key
                        && !existing.contains(&project_id)
                    {
                        self.operations.note(
                            key,
                            &crate::operations::OperationNotes {
                                created: vec![project_id.clone()],
                                ..Default::default()
                            },
                        );
                    }
                    added = Some((project_id, engine_message.clone()));
                    let mut statuses = wire_statuses_from_reaction(&reaction);
                    // A bare added outcome says nothing on its own, so the add
                    // reports the engine's sentence; one beside the busy of a
                    // still-running save keeps only that busy.
                    if statuses.is_empty() {
                        statuses.push(WireStatus::new("info", engine_message));
                    }
                    statuses
                }
                None => wire_statuses_from_reaction(&reaction),
            },
            // A rolled-back add surfaces as an error-toned Status; relay it
            // verbatim so the user learns the add failed and was undone.
            Err(e) => vec![WireStatus::new(
                "error",
                format!("{add_failed_prefix}: {e:#}"),
            )],
        };
        self.current_origin = crate::statusline::StatusScope::All;
        ProjectAddResult { statuses, added }
    }

    /// Drive a checkout reaction: on a `DispatchProjectDefaultBranchCheckout`, spawn worker 2 to
    /// run `git switch` off-thread, mirroring the TUI. Its completion's status is broadcast by the
    /// actor's drain; other reactions return `[]`.
    pub fn drive_checkout_followup(&mut self, reaction: &EventReaction) -> Vec<WireStatus> {
        match reaction {
            EventReaction::DispatchProjectDefaultBranchCheckout {
                project,
                default_branch,
                status_op_id,
            } => {
                let action = NonDefaultBranchAction::CheckoutProjectDefault {
                    project: project.clone(),
                };
                let target_branch = default_branch.clone();
                // Forward the checkout op's id into worker 2 so its eventual
                // `NonDefaultBranchCheckoutCompleted` resolves the right op.
                let status_op_id = status_op_id.clone();
                let worker_tx = self.worker_tx.clone();
                let guard = self.checkout_move_guard();
                // A panic in the switch still answers, or the repository's
                // in-flight key and the keyed busy would never be released.
                std::thread::spawn(move || {
                    crate::project_browser::run_checkout_job_reporting_panics(
                        action,
                        target_branch,
                        worker_tx,
                        status_op_id,
                        |action, branch, tx, id| {
                            crate::project_browser::run_add_project_checkout_job(
                                action, branch, &tx, id, &guard,
                            );
                        },
                    );
                });
                vec![]
            }
            _ => vec![],
        }
    }

    /// Start a delete whose worktree removal runs on a worker: the busy keyed to its
    /// final, the agent's facts kept for the report, and the session vanished now.
    fn start_async_delete(
        &mut self,
        session_id: &str,
        busy_message: &crate::status_text::StatusText,
    ) -> Vec<WireStatus> {
        // Mint a keyed op whose id correlates this busy to the final resolved when the
        // git-removal worker reports back, stashed by session id.
        let op = crate::engine::status_op(busy_message.clone())
            .resolve_in_handler(|o: &crate::engine::WebDeleteOutcome| delete_final(o));
        let op = op.with_scope(self.current_origin.clone());
        let pending = WireStatus::from_update(&self.begin_status_op(&op));
        let op_key = op.id().to_string();
        self.note_delete_final_key(session_id, &op_key);
        self.pending_delete_ops_web
            .insert(session_id.to_string(), op);
        // Snapshot the agent before it is vanished below: the completion authors the report from
        // these facts, and resolves the project here for the same reason.
        if let Some(session) = self.sessions.iter().find(|s| s.id == session_id) {
            let project_name = session
                .project_id()
                .and_then(|id| self.projects.iter().find(|p| p.id == id))
                .map(|p| p.name.clone());
            self.pending_delete_reports_web.insert(
                session_id.to_string(),
                DeleteReportFacts::from_session(session, project_name),
            );
        }
        // Vanish the session now: its PTY and terminals are already SIGTERMed and held for a reap.
        // Use the engine method, not `Command::FinishDeleteSession`, whose removal describes nothing yet.
        let _ = self.finish_delete_session(session_id);
        // A client that followed the delete through its look for a mount follows
        // it from here, and learns the agent went.
        self.operations.hand_off(
            &crate::engine::mount_check::delete_after_look_key(session_id),
            &op_key,
        );
        self.operations.note(
            &op_key,
            &crate::operations::OperationNotes {
                removed: vec![session_id.to_string()],
                ..Default::default()
            },
        );
        vec![pending]
    }

    /// Drive a delete reaction to completion, used by `apply_wire` and the web actor's worker
    /// drain, so deletions finish without a view layer. Non-delete reactions return `[]`.
    pub fn drive_delete_followup(&mut self, reaction: &EventReaction) -> Vec<WireStatus> {
        self.drive_delete_followup_begun_by(reaction, &|_| true)
    }

    /// [`Self::drive_delete_followup`], carrying on only the deletes `begins_here`
    /// takes: the others are carried on by the surface that asked for them.
    pub fn drive_delete_followup_begun_by(
        &mut self,
        reaction: &EventReaction,
        begins_here: &dyn Fn(&crate::engine::BeginDeleteSessionView) -> bool,
    ) -> Vec<WireStatus> {
        match reaction {
            EventReaction::Multi(items) => items
                .iter()
                .flat_map(|item| self.drive_delete_followup_begun_by(item, begins_here))
                .collect(),
            EventReaction::BeginDeleteSessionView(view) if !begins_here(view) => vec![],
            other => self.drive_one_delete_followup(other),
        }
    }

    /// Start the delete `view` carries on, delivering its statuses to the scope of the
    /// request that asked, which is not the scope in force while worker events drain.
    fn carry_on_delete_as_asked(
        &mut self,
        view: &crate::engine::BeginDeleteSessionView,
    ) -> Vec<WireStatus> {
        let origin = std::mem::replace(&mut self.current_origin, view.scope.clone());
        let statuses = match &view.outcome {
            BeginDeleteSessionOutcome::AsyncStarted { busy_message } => {
                self.start_async_delete(&view.session_id, busy_message)
            }
            BeginDeleteSessionOutcome::Inline { removal } => {
                self.finish_delete_and_status(&view.session_id, removal.clone())
            }
            _ => vec![],
        };
        self.current_origin = origin;
        statuses
    }

    fn drive_one_delete_followup(&mut self, reaction: &EventReaction) -> Vec<WireStatus> {
        match reaction {
            EventReaction::BeginDeleteSessionView(view) => {
                match &view.outcome {
                    BeginDeleteSessionOutcome::AlreadyInFlight => vec![WireStatus::new(
                        "error",
                        "Deletion already in progress for this agent. Wait for it to finish.",
                    )],
                    BeginDeleteSessionOutcome::TabLaunching => vec![WireStatus::new(
                        "error",
                        "A tab is still launching for this agent. Try again in a moment.",
                    )],
                    BeginDeleteSessionOutcome::NotFound => vec![],
                    // Refused, not reinterpreted: dux never removes a standalone folder the user
                    // chose, so this is an error rather than a quiet info.
                    BeginDeleteSessionOutcome::Refused { message } => {
                        vec![WireStatus::new("error", message.clone())]
                    }
                    BeginDeleteSessionOutcome::Checking { busy } => {
                        vec![WireStatus::from_update(busy)]
                    }
                    BeginDeleteSessionOutcome::AsyncStarted { .. }
                    | BeginDeleteSessionOutcome::Inline { .. } => {
                        self.carry_on_delete_as_asked(view)
                    }
                }
            }
            EventReaction::WorktreeRemoveSucceeded {
                session_id,
                branches,
                ..
            } => {
                if self.sessions.iter().any(|s| s.id == *session_id) {
                    self.finish_delete_and_status(
                        session_id,
                        WorktreeRemoval::Performed {
                            branches: branches.clone(),
                        },
                    )
                } else {
                    // The session record is gone: use the stashed snapshot when the web's own
                    // deferred delete vanished it; otherwise nothing is left to name. Either way
                    // resolve the keyed busy.
                    let outcome = match self.pending_delete_reports_web.remove(session_id) {
                        Some(facts) => {
                            let removal = WorktreeRemoval::Performed {
                                branches: branches.clone(),
                            };
                            self.note_delete_parts(
                                session_id,
                                crate::operations::agent_delete_parts(
                                    &facts.directory,
                                    &facts.branch_name,
                                    &facts.initial_branch,
                                    &removal,
                                ),
                            );
                            crate::engine::WebDeleteOutcome::Succeeded {
                                message: delete_session_status_message(&facts, &removal),
                                refused: removal.refused_a_branch(),
                            }
                        }
                        None => crate::engine::WebDeleteOutcome::SucceededGone,
                    };
                    self.resolve_web_delete_op(session_id, &outcome)
                }
            }
            EventReaction::WorktreeRemoveWaiting {
                session_id,
                message,
            } => match self.pending_delete_ops_web.get(session_id) {
                // The delete's own toast says what the removal is waiting for.
                Some(op) => wire_statuses_from_reaction(&EventReaction::Status(
                    op.progress(message.clone()),
                )),
                None => vec![],
            },
            EventReaction::WorktreeRemoveFailed {
                session_id,
                message,
            } => {
                // Read the snapshot before resolving, which consumes it: the
                // failure names the agent whose worktree is still on disk.
                let facts = self.pending_delete_reports_web.get(session_id).cloned();
                if let Some(facts) = &facts {
                    self.note_delete_parts(
                        session_id,
                        crate::operations::agent_delete_failure_parts(
                            &facts.directory,
                            &facts.branch_name,
                            message.message(),
                        ),
                    );
                }
                self.resolve_web_delete_op(
                    session_id,
                    &crate::engine::WebDeleteOutcome::Failed {
                        message: delete_session_failure_message(facts.as_ref(), message),
                    },
                )
            }
            EventReaction::WorktreeRemoveKept {
                session_id,
                reason,
                said,
                branches,
            } => self.resolve_kept_web_delete(session_id, reason, *said, branches),
            _ => vec![],
        }
    }

    /// End the records following a from-PR create's lookup on the keyless status
    /// that says why no create started; the lookup's own key is only ever cleared.
    fn finish_pr_lookup_operation(&self, lookup: &str, status: Option<&WireStatus>) {
        let (tone, message, segments) = match status {
            Some(status) => (
                crate::statusline::StatusTone::from_wire(&status.tone),
                status.message.as_str(),
                status.segments.as_deref(),
            ),
            None => (crate::statusline::StatusTone::Error, "", None),
        };
        self.operations
            .finish_by_key(lookup, tone, message, segments, std::time::Instant::now());
    }

    /// Tell the record following this agent's delete, if any, what became of its
    /// worktree and branches.
    fn note_delete_parts(&self, session_id: &str, parts: Vec<crate::operations::OperationPart>) {
        let key = self
            .pending_delete_ops_web
            .get(session_id)
            .map(|op| op.id().to_string());
        self.note_operation(
            key.as_deref(),
            &crate::operations::OperationNotes {
                parts,
                ..Default::default()
            },
        );
    }

    /// Pop the web delete op for `session_id` and resolve it into its keyed final. Returns `[]`
    /// when no op is stashed (the TUI path, or a synthetic completion with no `AsyncStarted`).
    /// Resolve a web delete whose worktree was kept for `reason`, said as `said`, noting in
    /// the delete's record what became of the worktree and of each branch, `branches` when the
    /// removal handled them itself.
    fn resolve_kept_web_delete(
        &mut self,
        session_id: &str,
        reason: &StatusText,
        said: crate::engine::KeptSaid,
        branches: &[crate::branch_history::BranchOutcome],
    ) -> Vec<WireStatus> {
        let facts = self.pending_delete_reports_web.get(session_id).cloned();
        if let Some(facts) = &facts {
            self.note_delete_parts(
                session_id,
                crate::operations::agent_delete_kept_parts(
                    &facts.directory,
                    &facts.branch_name,
                    reason.message(),
                    said,
                    branches,
                ),
            );
        }
        self.resolve_web_delete_op(
            session_id,
            &crate::engine::WebDeleteOutcome::Kept {
                message: delete_session_kept_message(facts.as_ref(), reason, said),
                said,
            },
        )
    }

    fn resolve_web_delete_op(
        &mut self,
        session_id: &str,
        outcome: &crate::engine::WebDeleteOutcome,
    ) -> Vec<WireStatus> {
        self.pending_delete_reports_web.remove(session_id);
        match self.pending_delete_ops_web.remove(session_id) {
            Some(op) => wire_statuses_from_reaction(&op.resolve(outcome).into_reaction()),
            None => vec![],
        }
    }

    /// Resolve a launch report into the web launch op's final (unkeyed when none is stashed), and
    /// finish the records of a tab a route created or started. Slot-ness comes from the snapshot.
    pub fn drive_web_launch_followup(&mut self, reaction: &EventReaction) -> WebFollowupStatuses {
        if let EventReaction::Multi(items) = reaction {
            let mut combined = WebFollowupStatuses::default();
            for item in items {
                let part = self.drive_web_launch_followup(item);
                combined.statuses.extend(part.statuses);
                combined.clear_keys.extend(part.clear_keys);
            }
            return combined;
        }
        let followup = self.web_launch_followup_statuses(reaction);
        if let Some(report) = launch_report(reaction) {
            let first = followup.statuses.first();
            self.finish_launch_operations(
                &report.key,
                report.tab_id.as_deref(),
                if report.launched {
                    crate::operations::LaunchEnded::Launched
                } else {
                    crate::operations::LaunchEnded::Failed
                },
                first.map_or("", |s| s.message.as_str()),
                first.and_then(|s| s.segments.as_deref()),
            );
        }
        followup
    }

    fn web_launch_followup_statuses(&mut self, reaction: &EventReaction) -> WebFollowupStatuses {
        match reaction {
            EventReaction::AgentLaunchReadyView(outcome) => match &outcome.view {
                AgentLaunchReadyView::Reconnect { status_message }
                | AgentLaunchReadyView::ResumeFallback { status_message, .. } => {
                    if self.is_slot_tab(&outcome.session, TabIdRef::new(&outcome.tab_id)) {
                        // The session-slot tab: its reconnect op is stashed under the session id,
                        // not the tab id.
                        self.resolve_web_launch_op_or(
                            &outcome.session.id,
                            &crate::engine::LaunchOutcome::Ready {
                                status_message: status_message.clone(),
                                quiet_on: outcome.status_quiet,
                            },
                        )
                    } else {
                        // A support tab has no op stashed under its id, so emit a status keyed by
                        // the tab, as the failure path does; an unkeyed toast could be clobbered by
                        // an unrelated one.
                        WebFollowupStatuses {
                            statuses: vec![WireStatus {
                                quiet_on: outcome.status_quiet,
                                ..WireStatus::new("info", status_message.clone())
                                    .with_key(format!("tab-launch-{}", outcome.tab_id))
                            }],
                            clear_keys: Vec::new(),
                        }
                    }
                }
                AgentLaunchReadyView::SessionMissing => self.resolve_web_launch_op_or(
                    &outcome.session.id,
                    &crate::engine::LaunchOutcome::Missing,
                ),
                // StartupAutoReopen success is silent (mirrors the TUI). A create
                // commit/persist-fail final is resolved engine-side, not here.
                AgentLaunchReadyView::StartupAutoReopen
                | AgentLaunchReadyView::CreateCommitted { .. }
                | AgentLaunchReadyView::CreatePersistFailed { .. } => {
                    WebFollowupStatuses::default()
                }
            },
            EventReaction::AgentLaunchFailedView(outcome) => match outcome.as_ref() {
                AgentLaunchFailedOutcome::Reconnect {
                    session_id,
                    agent_label,
                    message,
                } => self.resolve_web_launch_op_or(
                    session_id,
                    &crate::engine::LaunchOutcome::ReconnectFailed {
                        branch_name: agent_label.clone(),
                        message: message.clone(),
                    },
                ),
                AgentLaunchFailedOutcome::ForceReconnect {
                    session_id,
                    agent_label,
                    message,
                } => self.resolve_web_launch_op_or(
                    session_id,
                    &crate::engine::LaunchOutcome::ForceReconnectFailed {
                        branch_name: agent_label.clone(),
                        message: message.clone(),
                    },
                ),
                // Startup-auto-reopen failure is an unkeyed warning, since no web busy precedes
                // it; resume-fallback failure is silent. Both mirror the TUI.
                AgentLaunchFailedOutcome::StartupAutoReopen {
                    agent_label,
                    message,
                    ..
                } => WebFollowupStatuses {
                    statuses: vec![WireStatus::new(
                        "warning",
                        crate::status_text![
                            "Couldn't auto-reopen agent ",
                            q(agent_label),
                            ": ",
                            message.clone()
                        ],
                    )],
                    clear_keys: Vec::new(),
                },
                // Support-tab launch failure: surface the real error as a warning keyed to the
                // tab, so a failed relaunch says why nothing came up, never a "can't resume" note.
                AgentLaunchFailedOutcome::Tab {
                    tab_id,
                    agent_label,
                    message,
                    ..
                } => WebFollowupStatuses {
                    // Keyed by the tab so an unrelated unkeyed toast cannot clobber this warning,
                    // and so the web client can clear its "started" latch for the tab.
                    statuses: vec![
                        WireStatus::new(
                            "warning",
                            crate::status_text![
                                "Tab launch failed for ",
                                q(agent_label),
                                ": ",
                                message.clone()
                            ],
                        )
                        .with_key(format!("tab-launch-{tab_id}")),
                    ],
                    clear_keys: Vec::new(),
                },
                // A create-kind failure is resolved engine-side. `Silent` is a ghost-tab failure:
                // the row is already gone, so there is nothing to surface.
                AgentLaunchFailedOutcome::ResumeFallback
                | AgentLaunchFailedOutcome::Create { .. }
                | AgentLaunchFailedOutcome::Silent => WebFollowupStatuses::default(),
            },
            _ => WebFollowupStatuses::default(),
        }
    }

    /// Resolve the web launch op for `session_id`, or apply the same final unkeyed when none is
    /// stashed. A clear becomes a `clear_keys` entry, or a no-op on the keyless path.
    fn resolve_web_launch_op_or(
        &mut self,
        session_id: &str,
        outcome: &crate::engine::LaunchOutcome,
    ) -> WebFollowupStatuses {
        match self.pending_web_launch_ops.remove(session_id) {
            Some(op) => match op.resolve(outcome).into_reaction() {
                EventReaction::Status(update) => WebFollowupStatuses {
                    statuses: vec![WireStatus::from_update(&update)],
                    clear_keys: Vec::new(),
                },
                EventReaction::ClearStatus(key) => WebFollowupStatuses {
                    statuses: Vec::new(),
                    clear_keys: vec![key],
                },
                _ => WebFollowupStatuses::default(),
            },
            None => match crate::engine::launch_outcome_final(outcome) {
                crate::engine::Final::Message {
                    tone,
                    text,
                    segments,
                    ask,
                    sticky,
                    quiet_on,
                    uncut,
                } => WebFollowupStatuses {
                    statuses: vec![{
                        let s =
                            WireStatus::new(tone.as_wire(), StatusText::from_parts(text, segments));
                        let s = WireStatus { ask, uncut, ..s };
                        let s = if sticky { s.sticky() } else { s };
                        // The outcome decided its own per-surface answer; this
                        // path carries the web half rather than re-deciding it.
                        WireStatus { quiet_on, ..s }
                    }],
                    clear_keys: Vec::new(),
                },
                // No op and no busy to dismiss: nothing to do.
                crate::engine::Final::Clear => WebFollowupStatuses::default(),
            },
        }
    }

    fn finish_delete_and_status(
        &mut self,
        session_id: &str,
        removal: WorktreeRemoval,
    ) -> Vec<WireStatus> {
        // A stashed keyed op means the async path emitted the busy, so its success message must
        // resolve that op; the inline path has none and falls back to an unkeyed status. The
        // session is still here, so the cascade authors the report itself.
        self.pending_delete_reports_web.remove(session_id);
        let refused = removal.refused_a_branch();
        match self.apply(Command::FinishDeleteSession {
            session_id: session_id.to_string(),
            removal,
            update_status: true,
        }) {
            Ok(EventReaction::FinishDeleteSessionView(view)) => {
                let facts = DeleteReportFacts::from_finish_outcome(&view.outcome);
                let message = delete_session_status_message(&facts, &view.removal);
                self.note_delete_parts(
                    session_id,
                    crate::operations::agent_delete_parts(
                        &facts.directory,
                        &facts.branch_name,
                        &facts.initial_branch,
                        &view.removal,
                    ),
                );
                match self.pending_delete_ops_web.remove(session_id) {
                    Some(op) => wire_statuses_from_reaction(
                        &op.resolve(&crate::engine::WebDeleteOutcome::Succeeded {
                            message: message.clone(),
                            refused,
                        })
                        .into_reaction(),
                    ),
                    // Sticky for the same reason as the keyed warning above: a
                    // branch git refused to delete waits for the user to clear it.
                    None if refused => vec![WireStatus::new("warning", message).sticky()],
                    None => vec![WireStatus::new("info", message)],
                }
            }
            Ok(_) => vec![],
            Err(e) => match self.pending_delete_ops_web.remove(session_id) {
                Some(op) => wire_statuses_from_reaction(
                    &op.resolve(&crate::engine::WebDeleteOutcome::CleanupFailed {
                        message: format!("{e:#}"),
                    })
                    .into_reaction(),
                ),
                None => vec![WireStatus::new(
                    "error",
                    format!("Session cleanup failed: {e:#}"),
                )],
            },
        }
    }

    fn map_changes_command(&self, command: WireCommand) -> anyhow::Result<WireCommandMapping> {
        let mapped = match command {
            WireCommand::StageFile { session_id, path } => Command::StageFile {
                worktree_path: self.changes_worktree(&session_id)?,
                path,
            },
            WireCommand::UnstageFile { session_id, path } => Command::UnstageFile {
                worktree_path: self.changes_worktree(&session_id)?,
                path,
            },
            WireCommand::DiscardFile { session_id, path } => {
                let worktree_path = self.changes_worktree(&session_id)?;
                // Refused here, with no git: a path not plain inside the worktree
                // (`node_modules/..` is the whole worktree) never becomes a discard.
                if !crate::model::is_lexically_normal_path(&path) {
                    anyhow::bail!(
                        "refusing to discard {path:?}: it is not a plain path inside the worktree"
                    );
                }
                // The wire names no kind, so this is a file's discard: a plain file is deleted or
                // restored as it always was, and a folder is refused since only the confirmed
                // routes may delete one; tracked versus untracked is decided on the worker.
                Command::DiscardFileLive {
                    worktree_path,
                    path,
                }
            }
            WireCommand::CommitChanges {
                session_id,
                message,
            } => Command::CommitChanges {
                worktree_path: self.changes_worktree(&session_id)?,
                message,
                success_message: "Changes committed successfully.".to_string(),
            },
            WireCommand::Push { session_id } => Command::Push {
                // Push publishes a branch, which a standalone agent does not have. Refused on
                // the server, not merely hidden: this is an HTTP route, and a skipped UI could
                // otherwise reach a real push in the user's folder.
                worktree_path: PathBuf::from(
                    &self
                        .branch_git_workspace(
                            &session_id,
                            "push",
                            crate::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
                        )?
                        .worktree_path,
                ),
            },
            WireCommand::Pull { session_id } => Command::Pull {
                // Same gate as push, and for the same reason: a pull updates
                // the branch dux manages for this agent, and there is none.
                repo_path: PathBuf::from(
                    &self
                        .branch_git_workspace(
                            &session_id,
                            "pull into",
                            crate::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
                        )?
                        .worktree_path,
                ),
                target: PullTarget::Session,
                busy_message: "Pulling latest changes from remote\u{2026}".to_string().into(),
                already_running_message:
                    "Pull already in progress for this worktree. Wait for the current pull to finish."
                        .to_string().into(),
            },
            command => return Ok(WireCommandMapping::Unhandled(command)),
        };
        Ok(WireCommandMapping::Mapped(mapped))
    }

    /// A pull of the project's source checkout, refused when the project is unknown or its path is gone.
    fn pull_project_command(&self, project_id: &str) -> anyhow::Result<Command> {
        let project = self.project_or_unknown(project_id)?.clone();
        if project.path_missing {
            anyhow::bail!(crate::answer::Refused::status(crate::status_text![
                "Cannot refresh: path not found for ",
                q(&project.name)
            ]));
        }
        Ok(Command::Pull {
            repo_path: PathBuf::from(&project.path),
            target: PullTarget::Project {
                project_id: project.id,
                project_name: project.name.clone(),
                leading_branch: project.leading_branch.clone(),
            },
            busy_message: crate::status_text![
                "Refreshing project ",
                q(project.name),
                " from remote\u{2026}"
            ],
            already_running_message: crate::status_text![
                "Project refresh already in progress for ",
                q(project.name),
                ". Wait for the current pull to finish."
            ],
        })
    }

    /// Registering the repository at `path` as a project, refused when the path is not a usable
    /// repository or has no commits yet.
    fn add_project_command(
        &self,
        path: &str,
        name: &str,
        checked: Option<crate::route_checks::AddProjectChecked>,
    ) -> anyhow::Result<Command> {
        let checked = match checked {
            Some(checked) => {
                self.refuse_registered(&checked.validated)?;
                checked
            }
            None => crate::route_checks::check_add_project(path, &self.project_paths())?,
        };
        let crate::route_checks::AddProjectChecked {
            validated,
            branch,
            base: leading_branch,
        } = checked;
        let path_str = validated.to_string_lossy().to_string();
        let display_name = if name.trim().is_empty() {
            validated
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("project")
                .to_string()
        } else {
            name.trim().to_string()
        };
        let project = Project {
            id: uuid::Uuid::new_v4().to_string(),
            name: display_name.clone(),
            path: path_str,
            explicit_default_provider: None,
            default_provider: self.config.default_provider(),
            leading_branch: Some(leading_branch),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
            current_branch: branch.unwrap_or_default(),
            branch_status: ProjectBranchStatus::Unknown,
            path_missing: false,
            created_at: Some(chrono::Utc::now()),
        };
        let status_message =
            crate::status_text!["Added project ", q(display_name), " to the workspace."];
        Ok(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Add {
                project: Box::new(project),
                status_message,
            }),
            status_op_id: None,
        })
    }

    /// Hand one project setting to the project-persistence worker the TUI saves through, and
    /// answer the id its `ProjectPersistenceCompleted` will carry, so the caller can wait. A change
    /// a config reload holds back keeps that id and is saved when the reload lands.
    ///
    /// # Errors
    ///
    /// Refuses any other command, an unknown project, and a change refused
    /// before it was handed to the worker; nothing was saved.
    pub fn dispatch_project_setting(&mut self, command: WireCommand) -> anyhow::Result<String> {
        if !matches!(
            command,
            WireCommand::UpdateProjectProvider { .. }
                | WireCommand::UpdateProjectAutoReopen { .. }
                | WireCommand::UpdateProjectStartupCommand { .. }
                | WireCommand::ChangeProjectEnv { .. }
        ) {
            anyhow::bail!("only a project setting is saved this way");
        }
        let WireCommandMapping::Mapped(Command::PersistProject { action, .. }) =
            self.map_project_command(command)?
        else {
            anyhow::bail!("a project setting did not map to a project change");
        };
        let save_id = crate::operations::mint_operation_id();
        // Registered before the change is handed over, so the completion can
        // never be routed before the web layer is known to be waiting on it.
        self.pending_web_project_saves.insert(save_id.clone());
        if let Err(error) = self.apply(Command::PersistProject {
            action,
            status_op_id: Some(save_id.clone()),
        }) {
            self.pending_web_project_saves.remove(&save_id);
            return Err(error);
        }
        Ok(save_id)
    }

    fn map_project_command(&self, command: WireCommand) -> anyhow::Result<WireCommandMapping> {
        let mapped = match command {
            WireCommand::PullProject { project_id } => self.pull_project_command(&project_id)?,
            WireCommand::ToggleAgentAutoReopen {
                session_id,
                enabled,
            } => {
                let branch_name = self.session_or_unknown(&session_id)?.display_label();
                Command::ToggleAgentAutoReopen {
                    session_id,
                    branch_name,
                    new_enabled: enabled,
                }
            }
            WireCommand::UpdateProjectProvider {
                project_id,
                provider,
            } => {
                let project_name = self.project_name(&project_id)?;
                Command::PersistProject {
                    action: Box::new(ProjectPersistenceAction::UpdateDefaultProvider {
                        project_id,
                        project_name,
                        provider: provider.map(ProviderKind::new),
                        global_default: self.config.default_provider(),
                    }),
                    status_op_id: None,
                }
            }
            WireCommand::UpdateProjectAutoReopen {
                project_id,
                auto_reopen_agents,
            } => {
                let project_name = self.project_name(&project_id)?;
                Command::PersistProject {
                    action: Box::new(ProjectPersistenceAction::UpdateAutoReopen {
                        project_id,
                        project_name,
                        auto_reopen_agents,
                    }),
                    status_op_id: None,
                }
            }
            WireCommand::UpdateProjectStartupCommand {
                project_id,
                startup_command,
            } => {
                let project_name = self.project_name(&project_id)?;
                Command::PersistProject {
                    action: Box::new(ProjectPersistenceAction::UpdateStartupCommand {
                        project_id,
                        project_name,
                        startup_command,
                    }),
                    status_op_id: None,
                }
            }
            WireCommand::ChangeProjectEnv {
                project_id,
                changes,
            } => {
                check_project_env_changes(&changes)?;
                let project_name = self.project_name(&project_id)?;
                Command::PersistProject {
                    action: Box::new(ProjectPersistenceAction::ChangeEnv {
                        project_id,
                        project_name,
                        changes,
                    }),
                    status_op_id: None,
                }
            }
            WireCommand::AddProject {
                path,
                name,
                checked,
            } => self.add_project_command(&path, &name, checked)?,
            WireCommand::RemoveProject { project_id } => Command::RemoveProject {
                project_name: self.project_label(&project_id),
                project_id,
            },
            WireCommand::DeleteProject { project_id } => Command::DeleteProject {
                project_name: self.project_label(&project_id),
                project_id,
            },
            command => return Ok(WireCommandMapping::Unhandled(command)),
        };
        Ok(WireCommandMapping::Mapped(mapped))
    }

    /// The project's name, or its short id when no project has `project_id`.
    fn project_label(&self, project_id: &str) -> String {
        self.projects
            .iter()
            .find(|p| p.id == project_id)
            .map_or_else(
                || crate::sidebar::short_project_id(project_id),
                |p| p.name.clone(),
            )
    }

    fn create_agent_command(
        &self,
        project_id: &str,
        name: &str,
        copy_uncommitted_changes: Option<bool>,
        existing_branch: ExistingBranch,
        name_checked: Option<&str>,
    ) -> anyhow::Result<Command> {
        let use_existing_branch = existing_branch == ExistingBranch::Attach;
        let project = self.project_or_unknown(project_id)?.clone();
        let trimmed = name.trim();
        let custom_name = if trimmed.is_empty() {
            None
        } else {
            if !crate::git::is_valid_agent_name(trimmed) {
                return Err(
                    crate::answer::Refused::prose(crate::git::invalid_agent_name_refusal(trimmed))
                        .into(),
                );
            }
            Some(trimmed.to_string())
        };
        // The route asks git about the name on the blocking pool and says which name it found
        // free; only a name nobody asked about is asked here. A branch made either side of the
        // check is the same race as one made before the create worker runs.
        if !use_existing_branch
            && let Some(name) = &custom_name
            && name_checked != Some(name.as_str())
            && matches!(
                crate::git::create_agent_branch_preflight(
                    std::path::Path::new(&project.path),
                    name,
                ),
                crate::git::CreateAgentBranchPlan::ExistingBranch { .. }
            )
        {
            anyhow::bail!(crate::answer::Refused::status(
                crate::agent_job::existing_branch_refusal(name)
            ));
        }
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name,
            use_existing_branch,
            pull_before_create: self.config.defaults.pull_before_creating_agent_by_default,
            copy_uncommitted_changes: copy_uncommitted_changes
                .unwrap_or(self.config.defaults.copy_uncommitted_changes_by_default),
            cloned: None,
        };
        Ok(Command::DispatchCreateAgentRequest {
            request: Box::new(request),
            busy_message: "Creating a new agent\u{2026}".to_string().into(),
            term_size: (80, 24),
        })
    }

    fn fork_session_command(&self, session_id: &str, name: &str) -> anyhow::Result<Command> {
        let project_id = self
            .branch_git_workspace(
                session_id,
                "fork",
                crate::engine::STANDALONE_ADD_AS_PROJECT_REMEDY,
            )?
            .project_id
            .to_string();
        let source_session = self.session_or_unknown(session_id)?.clone();
        let project = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
            .ok_or_else(|| crate::engine::unknown_project(&project_id))?;
        let source_label = source_session.display_label();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Agent name cannot be empty.");
        }
        if !crate::git::is_valid_agent_name(trimmed) {
            return Err(
                crate::answer::Refused::prose(crate::git::invalid_agent_name_refusal(trimmed))
                    .into(),
            );
        }
        let name = trimmed.to_string();
        let busy_message = crate::status_text![
            "Forking agent ",
            q(source_label),
            " as ",
            q(name),
            " by cloning its current \
             worktree contents into a fresh session..."
        ];
        let request = CreateAgentRequest::ForkSession {
            project,
            source_session: Box::new(source_session),
            source_label,
            custom_name: Some(name),
        };
        Ok(Command::DispatchCreateAgentRequest {
            request: Box::new(request),
            busy_message,
            term_size: (80, 24),
        })
    }

    fn adopt_worktree_command(
        &self,
        project_id: &str,
        worktree_path: &str,
        name: &str,
        checked: Option<crate::route_checks::AdoptChecked>,
    ) -> anyhow::Result<Command> {
        let project = self.project_or_unknown(project_id)?.clone();
        let entry = match checked {
            // The route listed the worktrees on the blocking pool; what can have changed is an
            // agent taking the worktree, which the sessions in memory say by their real location.
            Some(checked) => {
                if let Some(holder) = self.sessions.iter().find(|session| {
                    crate::engine::real_folders::same_known_folder(
                        session.directory(),
                        &checked.path.to_string_lossy(),
                    )
                }) {
                    let held = crate::worker::WorktreeUnavailable::HeldByAgent(
                        crate::worker::WorktreeHolder {
                            session_id: holder.id.clone(),
                            name: holder.display_label(),
                        },
                    );
                    return Err(crate::answer::Refused::prose(
                        crate::project_browser::worktree_unavailable_prose(
                            &held,
                            &checked.path,
                            &project.name,
                        ),
                    )
                    .into());
                }
                checked
            }
            None => crate::route_checks::check_adopt_worktree(
                &project,
                &self.paths,
                &self.sessions,
                &self.projects,
                worktree_path,
            )?,
        };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Agent name cannot be empty.");
        }
        if !crate::git::is_valid_agent_name(trimmed) {
            return Err(
                crate::answer::Refused::prose(crate::git::invalid_agent_name_refusal(trimmed))
                    .into(),
            );
        }
        let display_name = trimmed.to_string();
        let (whose, request) = match entry.made_by {
            crate::worker::WorktreeMaker::Dux => (
                " in existing worktree ",
                CreateAgentRequest::ExistingManagedWorktree {
                    project: project.clone(),
                    worktree_path: entry.path.clone(),
                    branch_name: entry.branch_name.clone(),
                    custom_name: Some(display_name.clone()),
                },
            ),
            crate::worker::WorktreeMaker::Person => (
                " in your worktree ",
                CreateAgentRequest::ExternalWorktree {
                    project: project.clone(),
                    worktree_path: entry.path.clone(),
                    branch_name: entry.branch_name.clone(),
                    custom_name: Some(display_name.clone()),
                    agents: Vec::new(),
                    projects: Vec::new(),
                },
            ),
            crate::worker::WorktreeMaker::Unknown(doubt) => {
                return Err(crate::answer::Refused::prose(
                    crate::project_browser::worktree_unavailable_prose(
                        &crate::worker::WorktreeUnavailable::MakerUnknown(doubt),
                        &entry.path,
                        &project.name,
                    ),
                )
                .into());
            }
        };
        let busy_message = crate::status_text![
            "Starting agent ",
            q(display_name),
            whose,
            n(entry.path.display()),
            " for project ",
            q(project.name),
            "..."
        ];
        Ok(Command::DispatchCreateAgentRequest {
            request: Box::new(request),
            busy_message,
            term_size: (80, 24),
        })
    }

    fn map_agent_command(&self, command: WireCommand) -> anyhow::Result<WireCommandMapping> {
        let mapped = match command {
            WireCommand::DeleteSession {
                session_id,
                delete_worktree,
                delete_branch,
                branches,
                delete_folder,
            } => Command::BeginDeleteSession {
                session_id,
                delete_worktree,
                delete_branch,
                branches,
                delete_folder,
            },
            WireCommand::CreateStandaloneAgent {
                folder,
                name,
                provider,
            } => {
                let (request, busy_message) =
                    self.plan_standalone_agent(&folder, &name, provider.as_deref())?;
                Command::DispatchCreateAgentRequest {
                    request: Box::new(request),
                    busy_message,
                    term_size: (80, 24),
                }
            }
            WireCommand::CreateStandaloneAgentInNewFolder { name, provider } => {
                let (request, busy_message) =
                    self.plan_standalone_agent_in_new_folder(&name, provider.as_deref())?;
                Command::DispatchCreateAgentRequest {
                    request: Box::new(request),
                    busy_message,
                    term_size: (80, 24),
                }
            }
            WireCommand::CreateAgent {
                project_id,
                name,
                copy_uncommitted_changes,
                use_existing_branch,
                name_checked,
            } => self.create_agent_command(
                &project_id,
                &name,
                copy_uncommitted_changes,
                if use_existing_branch {
                    ExistingBranch::Attach
                } else {
                    ExistingBranch::Refuse
                },
                name_checked.as_deref(),
            )?,
            WireCommand::ForkSession { session_id, name } => {
                self.fork_session_command(&session_id, &name)?
            }
            WireCommand::CreateAgentFromWorktree {
                project_id,
                worktree_path,
                name,
                checked,
            } => self.adopt_worktree_command(&project_id, &worktree_path, &name, checked)?,
            command => return Ok(WireCommandMapping::Unhandled(command)),
        };
        Ok(WireCommandMapping::Mapped(mapped))
    }

    fn update_macros_command(entries: Vec<WireMacroEntry>) -> anyhow::Result<Command> {
        let mut macros = crate::config::MacrosConfig::default();
        for entry in entries {
            let (name, checked) =
                crate::config::checked_macro(&entry.name, entry.text, &entry.surface)?;
            if macros.entries.contains_key(&name) {
                // quote-ok: a macro name is not a listed kind of name.
                anyhow::bail!("Name \"{name}\" is already in use. Choose another.");
            }
            macros.entries.insert(name, checked);
        }
        Ok(Command::UpdateMacros { macros })
    }

    /// The commands that reload or recover the config, reorder the sidebar, point the
    /// changed-files watch, run a macro, or change the macro list or the global environment.
    fn map_config_set_command(command: WireCommand) -> anyhow::Result<WireCommandMapping> {
        Ok(WireCommandMapping::Mapped(match command {
            WireCommand::PersistGlobalEnv { env, version } => {
                Command::ChangeConfigSet(ConfigSetChange::ReplaceEnv {
                    env,
                    read_at: version,
                })
            }
            WireCommand::ReloadConfig {} => Command::ReloadConfig,
            WireCommand::RecoverConfig {} => Command::RecoverConfig,
            WireCommand::ReorderAgents { session_ids } => Command::ReorderAgents { session_ids },
            WireCommand::ReorderProjects { project_ids, .. } => {
                Command::ReorderProjects { project_ids }
            }
            WireCommand::ReorderTerminals { terminal_ids } => {
                Command::ReorderTerminals { terminal_ids }
            }
            WireCommand::PlaceTerminalInList {
                terminal_id,
                after_agent,
            } => Command::PlaceTerminalInList {
                terminal_id,
                after_agent,
            },
            WireCommand::ReorderTerminalRowTabs {
                row_id,
                terminal_ids,
            } => Command::ReorderTerminalRowTabs {
                row_id,
                terminal_ids,
            },
            WireCommand::ReorderAgentTabs {
                session_id,
                tab_ids,
                ..
            } => Command::ReorderAgentTabs {
                session_id,
                tab_ids,
            },
            WireCommand::WatchChangedFiles { session_id } => {
                Command::WatchChangedFiles { session_id }
            }
            WireCommand::UpdateMacros { entries, version } => {
                let Command::UpdateMacros { macros } = Self::update_macros_command(entries)? else {
                    unreachable!("update_macros_command builds an UpdateMacros")
                };
                Command::ChangeConfigSet(ConfigSetChange::ReplaceMacros {
                    macros,
                    read_at: version,
                })
            }
            // The request is checked here; its effect on the set is decided when
            // it runs, against the config then (a reload may have deferred it).
            WireCommand::SetMacro {
                name,
                text,
                surface,
            } => {
                let Command::UpdateMacros { macros } =
                    Self::update_macros_command(vec![WireMacroEntry {
                        name,
                        text,
                        surface,
                    }])?
                else {
                    unreachable!("update_macros_command builds an UpdateMacros")
                };
                let (name, entry) = macros
                    .entries
                    .into_iter()
                    .next()
                    .expect("one entry in, one entry out");
                Command::ChangeConfigSet(ConfigSetChange::SetMacro { name, entry })
            }
            WireCommand::RemoveMacro { name } => {
                Command::ChangeConfigSet(ConfigSetChange::RemoveMacro { name })
            }
            WireCommand::SetGlobalEnvVar { name, value } => {
                crate::config::check_global_env_var(&name, &value)?;
                Command::ChangeConfigSet(ConfigSetChange::SetEnvVar { name, value })
            }
            WireCommand::RemoveGlobalEnvVar { name } => {
                Command::ChangeConfigSet(ConfigSetChange::RemoveEnvVar { name })
            }
            other => return Ok(WireCommandMapping::Unhandled(other)),
        }))
    }

    /// Offer `command` to each group of mappings in turn; what none of them
    /// claims comes back unhandled.
    fn map_grouped_command(&self, command: WireCommand) -> anyhow::Result<WireCommandMapping> {
        let command = match self.map_changes_command(command)? {
            WireCommandMapping::Unhandled(command) => command,
            mapped @ WireCommandMapping::Mapped(_) => return Ok(mapped),
        };
        let command = match self.map_project_command(command)? {
            WireCommandMapping::Unhandled(command) => command,
            mapped @ WireCommandMapping::Mapped(_) => return Ok(mapped),
        };
        let command = match self.map_agent_command(command)? {
            WireCommandMapping::Unhandled(command) => command,
            mapped @ WireCommandMapping::Mapped(_) => return Ok(mapped),
        };
        Self::map_config_set_command(command)
    }

    fn wire_to_command(&self, command: WireCommand) -> anyhow::Result<Command> {
        let command = match self.map_grouped_command(command)? {
            WireCommandMapping::Mapped(command) => return Ok(command),
            WireCommandMapping::Unhandled(command) => command,
        };
        Ok(match command {
            WireCommand::DeleteTerminal { terminal_id, force } => {
                Command::DeleteTerminal { terminal_id, force }
            }
            WireCommand::DeleteTerminalRow { row_id, force } => {
                Command::DeleteTerminalRow { row_id, force }
            }
            // Rename, Reconnect, CheckoutProjectDefaultBranch and
            // ChangeAgentProvider are NOT reconstructible into a single
            // `Command`: each needs `&mut self`. `apply_wire` intercepts them
            // before this immutable mapping, so reaching here means that
            // interception broke.
            WireCommand::StageFile { .. }
            | WireCommand::UnstageFile { .. }
            | WireCommand::DiscardFile { .. }
            | WireCommand::CommitChanges { .. }
            | WireCommand::Push { .. }
            | WireCommand::Pull { .. }
            | WireCommand::PullProject { .. }
            | WireCommand::ToggleAgentAutoReopen { .. }
            | WireCommand::UpdateProjectProvider { .. }
            | WireCommand::UpdateProjectAutoReopen { .. }
            | WireCommand::UpdateProjectStartupCommand { .. }
            | WireCommand::ChangeProjectEnv { .. }
            | WireCommand::AddProject { .. }
            | WireCommand::RemoveProject { .. }
            | WireCommand::DeleteProject { .. }
            | WireCommand::DeleteSession { .. }
            | WireCommand::CreateStandaloneAgent { .. }
            | WireCommand::CreateStandaloneAgentInNewFolder { .. }
            | WireCommand::CreateAgent { .. }
            | WireCommand::ForkSession { .. }
            | WireCommand::CreateAgentFromWorktree { .. }
            | WireCommand::RenameSession { .. }
            | WireCommand::ReconnectSession { .. }
            | WireCommand::RerunStartupCommand { .. }
            | WireCommand::CheckoutProjectDefaultBranch { .. }
            | WireCommand::ChangeProjectBaseBranch { .. }
            | WireCommand::AddProjectCheckoutDefault { .. }
            | WireCommand::AddProjectCreateInitialCommit { .. }
            | WireCommand::AddProjectInitRepo { .. }
            | WireCommand::CloneProject { .. }
            | WireCommand::ChangeAgentProvider { .. }
            | WireCommand::CreateAgentFromPr { .. }
            | WireCommand::AttachPullRequest { .. }
            | WireCommand::DetachPullRequest { .. }
            | WireCommand::HidePullRequest { .. }
            | WireCommand::ShowPullRequest { .. }
            | WireCommand::SetPullRequestSort { .. }
            | WireCommand::MovePullRequest { .. }
            | WireCommand::ReorderPullRequests { .. }
            | WireCommand::RefreshPullRequests { .. }
            | WireCommand::StopProgramsAndDeleteWorktree { .. }
            | WireCommand::KeepWorktreeWithPrograms { .. }
            | WireCommand::SetChangesPaneVisible { .. }
            | WireCommand::SetInstanceIdentity { .. }
            | WireCommand::SetSettings(..)
            | WireCommand::ToggleRandomizedPetNameDefault {}
            | WireCommand::TogglePrBannerPosition {}
            | WireCommand::SetAgentSort { .. }
            | WireCommand::ToggleCopyOnSelect {}
            | WireCommand::ToggleGithubIntegration {}
            | WireCommand::RecheckGithub {}
            | WireCommand::ToggleAlwaysShowTabStrip {}
            | WireCommand::ToggleHideFinishedPullRequests {}
            | WireCommand::ToggleTabReachesAgent {}
            | WireCommand::SetTailscaleMode { .. }
            | WireCommand::KillSessionPty { .. }
            | WireCommand::DetachAgent { .. }
            | WireCommand::RecreateWorkingCopy { .. }
            | WireCommand::CloseAgentTab { .. }
            | WireCommand::StopAgentTab { .. }
            | WireCommand::StartNewConversation { .. }
            | WireCommand::ChangeAgentTabProvider { .. }
            | WireCommand::MakeAgentTabFirst { .. }
            | WireCommand::SetLastFocusedTab { .. }
            | WireCommand::PersistGlobalEnv { .. }
            | WireCommand::ReloadConfig {}
            | WireCommand::RecoverConfig {}
            | WireCommand::UpdateMacros { .. }
            | WireCommand::SetMacro { .. }
            | WireCommand::RemoveMacro { .. }
            | WireCommand::SetGlobalEnvVar { .. }
            | WireCommand::RemoveGlobalEnvVar { .. }
            | WireCommand::SaveProviders { .. }
            | WireCommand::ReorderAgents { .. }
            | WireCommand::ReorderProjects { .. }
            | WireCommand::ReorderTerminals { .. }
            | WireCommand::PlaceTerminalInList { .. }
            | WireCommand::ApplySidebarOrder { .. }
            | WireCommand::ReorderTerminalRowTabs { .. }
            | WireCommand::ReorderAgentTabs { .. }
            | WireCommand::WatchChangedFiles { .. } => Self::unreachable_changes_command(),
        })
    }

    /// The variants `apply_wire` handles before the mapping above; reaching
    /// here means that interception broke.
    fn unreachable_changes_command() -> ! {
        unreachable!(
            "changes commands are mapped before the remaining wire_to_command dispatch; rename/reconnect/rerun-startup-command/checkout-default-branch/add-project-checkout-default/change-provider/create-agent-from-pr/set-changes-pane-visible/set-instance-identity/set-settings/toggle-randomized-pet-name-default/toggle-pr-banner-position/set-agent-sort/toggle-copy-on-select/toggle-github-integration/toggle-always-show-tab-strip/toggle-hide-finished-pull-requests/toggle-tab-reaches-agent/kill-session-pty/detach-agent/recreate-working-copy/close-agent-tab/stop-agent-tab/change-agent-tab-provider/make-agent-tab-first/set-last-focused-tab are handled in apply_wire before wire_to_command"
        )
    }

    fn session_or_unknown(&self, session_id: &str) -> anyhow::Result<&crate::model::AgentSession> {
        self.session_by_id(session_id)
            .ok_or_else(|| crate::engine::unknown_session(session_id))
    }

    fn project_or_unknown(&self, project_id: &str) -> anyhow::Result<&Project> {
        self.projects
            .iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| crate::engine::unknown_project(project_id))
    }

    fn project_name(&self, project_id: &str) -> anyhow::Result<String> {
        Ok(self.project_or_unknown(project_id)?.name.clone())
    }

    /// The directory a changes-panel mutation may run in: a managed worktree, or
    /// a standalone folder that is a repository; an unclassified folder is refused.
    fn changes_worktree(&self, session_id: &str) -> anyhow::Result<PathBuf> {
        let access = self
            .session_git_access(session_id)
            .ok_or_else(|| crate::engine::unknown_session(session_id))?;
        if !access.mutations_allowed() {
            anyhow::bail!(
                "{}",
                access
                    .quiet_reason()
                    .unwrap_or_else(|| "dux cannot work with git in this folder.".to_string())
            );
        }
        Ok(access.directory().to_path_buf())
    }

    /// Refuse `validated` when a project already has it, by the real location
    /// remembered at load, so a symlinked spelling is caught without a filesystem read.
    fn refuse_registered(&self, validated: &std::path::Path) -> anyhow::Result<()> {
        if self.projects.iter().any(|project| {
            crate::engine::real_folders::same_known_folder(
                &project.path,
                &validated.to_string_lossy(),
            )
        }) {
            anyhow::bail!(crate::answer::Refused::prose(
                crate::add_project_prose::already_registered_prose(validated)
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_built_from_parts_carries_its_segments_on_the_wire() {
        let update = StatusUpdate::info(crate::status_text![
            "Checked out ",
            q("main"),
            " in ",
            n("/src/app"),
            "."
        ]);
        let wire = WireStatus::from_update(&update);
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["message"], "Checked out \"main\" in /src/app.");
        assert_eq!(
            json["segments"],
            serde_json::json!([
                "Checked out ",
                {"name": "main", "quoted": true},
                " in ",
                {"name": "/src/app", "quoted": false},
                "."
            ])
        );
        let back: WireStatus = serde_json::from_value(json).unwrap();
        assert_eq!(back, wire);
    }

    #[test]
    fn a_plain_status_leaves_the_segments_field_out() {
        let wire = WireStatus::from_update(&StatusUpdate::info(format!("plain {}", 1)));
        let json = serde_json::to_value(&wire).unwrap();
        assert!(json.get("segments").is_none(), "got {json}");
        let old: WireStatus =
            serde_json::from_value(serde_json::json!({"tone": "info", "message": "m"})).unwrap();
        assert_eq!(old.segments, None);
    }

    #[test]
    fn a_resolved_final_carries_its_segments_into_the_reaction() {
        let final_ = crate::engine::Final::warning(crate::status_text!["Kept ", q("dev"), "."]);
        let reaction = crate::engine::ResolvedFinal::new("op-1", final_).into_reaction();
        let statuses = wire_statuses_from_reaction(&reaction);
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].message, "Kept \"dev\".");
        assert_eq!(
            statuses[0].segments.as_deref(),
            crate::status_text!["Kept ", q("dev"), "."].segments()
        );
    }
    use crate::engine::test_support::{
        sample_project, sample_session, sample_standalone_session, settle_gh_probe, test_engine,
    };
    use crate::engine::{DeleteTerminalView, InFlightKey};
    use crate::ids::TabId;
    use crate::model::AgentSession;
    use crate::statusline::StatusTone;
    use crate::worker::WorkerEvent;
    use std::path::Path;

    /// A standalone agent in a new folder needs a name, because the name is
    /// what the folder is called, and the name follows the agent-name rules.
    #[test]
    fn a_standalone_agent_in_a_new_folder_needs_a_valid_name() {
        let (mut engine, _tmp) = test_engine();
        let refusal = |engine: &mut Engine, name: &str| {
            engine
                .apply_wire(WireCommand::CreateStandaloneAgentInNewFolder {
                    name: name.to_string(),
                    provider: None,
                })
                .err()
                .map(|err| err.to_string())
        };
        let empty = refusal(&mut engine, "  ");
        let invalid = refusal(&mut engine, "has space");
        let accepted = refusal(&mut engine, "brave-otter");
        // The accepted name starts a create that makes its folder on a worker
        // thread: it ends before any assertion can fail and leave it running.
        crate::engine::test_support::settle_agent_create(&mut engine);
        let empty = empty.expect("an empty name is refused");
        assert!(empty.contains("needs a name"), "{empty}");
        let invalid = invalid.expect("an invalid name is refused");
        assert!(invalid.contains("Invalid agent name"), "{invalid}");
        assert_eq!(accepted, None);
    }

    /// An agent recorded at the folder a new one would get keeps that name,
    /// even while the folder itself is missing.
    #[test]
    fn a_new_folder_an_agent_is_recorded_at_is_refused_though_the_folder_is_missing() {
        let (mut engine, _tmp) = test_engine();
        let root = engine.standalone_agents_root();
        let folder = root.join("otter");
        engine.sessions.push(sample_standalone_session(
            "otter-agent",
            &folder.to_string_lossy(),
        ));
        let refused = engine
            .apply_wire(WireCommand::CreateStandaloneAgentInNewFolder {
                name: "otter".to_string(),
                provider: None,
            })
            .expect_err("the name is taken")
            .to_string();
        assert!(refused.contains("Pick another name."), "{refused}");
        assert!(refused.contains("otter-agent"), "{refused}");
        assert!(!folder.exists(), "nothing is created");
    }

    /// The folder is accepted whatever it contains: a plain directory with no
    /// repository anywhere near it is the ordinary case, and the add-project
    /// validator (which rejects exactly that) must not be in the way.
    #[test]
    fn creating_a_standalone_agent_accepts_a_folder_that_is_not_a_repository() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let outcome = engine.apply_wire(WireCommand::CreateStandaloneAgent {
            folder: folder.path().to_string_lossy().to_string(),
            name: String::new(),
            provider: None,
        });
        assert!(
            outcome.is_ok(),
            "a plain folder is the ordinary case, got {:?}",
            outcome.err().map(|e| e.to_string())
        );
    }

    /// A folder that already has a standalone agent takes a second one, however
    /// it is spelled: each tab keeps its own conversation, so they do not mix.
    #[test]
    fn a_second_standalone_agent_may_use_a_folder_that_has_one() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("link");
        std::os::unix::fs::symlink(folder.path(), &link).unwrap();
        engine.sessions.push(sample_standalone_session(
            "sa1",
            &folder.path().to_string_lossy(),
        ));

        for spelling in [folder.path().to_path_buf(), link] {
            let planned = engine.plan_standalone_agent(&spelling.to_string_lossy(), "", None);
            assert!(
                planned.is_ok(),
                "{spelling:?}: {:?}",
                planned.err().map(|e| e.to_string())
            );
        }
    }

    /// A standalone agent cannot be aimed at a managed agent's working copy,
    /// however it is spelled: the working copy goes with its agent.
    #[test]
    fn a_standalone_agent_cannot_be_aimed_at_a_managed_agents_worktree() {
        let (mut engine, tmp) = test_engine();
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut managed = sample_session("s1", "p1", "feat");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine.sessions.push(managed);

        // Reached by a different spelling, to pin the canonical comparison.
        let link = tmp.path().join("link-to-wt");
        std::os::unix::fs::symlink(&worktree, &link).unwrap();
        let message = match engine.apply_wire(WireCommand::CreateStandaloneAgent {
            folder: link.to_string_lossy().to_string(),
            name: String::new(),
            provider: None,
        }) {
            Err(err) => err.to_string(),
            Ok(_) => panic!("a directory another agent occupies must be refused"),
        };
        assert!(
            message.contains("s1-title"),
            "the refusal must name who is already there, got {message:?}"
        );
        assert!(message.contains("working copy"), "and why, got {message:?}");
    }

    /// A link the person typed, which dux never looked at, leads to a managed
    /// agent's working copy: asked on the surfaces' thread, which compares by
    /// what dux learned, the create still refuses it with the plan's sentence
    /// and starts no agent there.
    #[test]
    fn a_standalone_create_through_a_link_dux_never_looked_at_is_refused() {
        let (mut engine, tmp) = test_engine();
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let mut managed = sample_session("s1", "p1", "feat");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine.sessions.push(managed);
        assert!(crate::folder_wait::place_now(&worktree).is_some());
        let link = tmp.path().join("never-looked-at");
        std::os::unix::fs::symlink(&worktree, &link).unwrap();

        let quiet = crate::folder_wait::ask_nothing();
        let started = engine.apply_wire(WireCommand::CreateStandaloneAgent {
            folder: link.to_string_lossy().to_string(),
            name: String::new(),
            provider: None,
        });
        drop(quiet);
        let refusal = match started {
            Err(err) => err.to_string(),
            Ok(_) => loop {
                let event = engine
                    .worker_rx
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .expect("the create ends");
                match &event {
                    crate::worker::WorkerEvent::CreateAgentFailed { message, .. } => {
                        break message.message().to_string();
                    }
                    crate::worker::WorkerEvent::AgentLaunchReady(_)
                    | crate::worker::WorkerEvent::AgentLaunchFailed(_) => {
                        break "the create went on to launch the agent".to_string();
                    }
                    _ => {}
                }
                engine.process_worker_event(event);
            },
        };
        assert!(
            refusal.contains("is the working copy of agent"),
            "{refusal}"
        );
        assert!(refusal.contains("s1-title"), "{refusal}");
        assert!(
            !refusal.contains('"'),
            "names are chips, not quoted: {refusal}"
        );
        assert_eq!(engine.sessions.len(), 1, "no standalone agent was made");
    }

    /// Two creates for the same folder cannot both be in flight: the
    /// process-global create lock serialises creates whole.
    #[test]
    fn two_creates_for_one_folder_cannot_both_be_in_flight() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().to_string_lossy().to_string();
        let create = || WireCommand::CreateStandaloneAgent {
            folder: path.clone(),
            name: String::new(),
            provider: None,
        };

        engine
            .apply_wire(create())
            .expect("the first create starts");
        assert!(
            engine.is_in_flight(&InFlightKey::CreateAgent),
            "and holds the process-global create lock while it runs"
        );

        assert!(engine.sessions.is_empty());
        let second = engine.apply_wire(create()).expect("the second is answered");
        let message = second.status.as_ref().map_or_default(|s| s.message.clone());
        assert_eq!(
            second.status.as_ref().map(|s| s.tone.as_str()),
            Some("error"),
            "the second create must be refused, got {message:?}"
        );
        assert!(
            message.contains("already being created"),
            "and refused by the create lock, which is what covers this window: {message:?}"
        );
    }

    /// Every row label falls back through the branch name, which does not
    /// exist here, so a non-empty title is a hard invariant rather than an
    /// option. The rule is a pure function so both surfaces derive the same
    /// name from the same folder.
    #[test]
    fn a_standalone_agent_without_a_typed_name_is_named_after_its_folder() {
        let name = crate::git::standalone_agent_title("", Path::new("/home/ada/My Notes! (2026)"));
        assert_eq!(name, "My-Notes-2026", "it comes from the folder");
        assert!(crate::git::is_valid_agent_name(&name), "{name:?}");
    }

    /// A folder whose name converts away to nothing still yields a valid name:
    /// the invariant is a valid, non-empty name, not "whatever the conversion
    /// produced".
    #[test]
    fn a_folder_whose_name_sanitizes_to_nothing_still_gets_a_name() {
        for path in ["/home/ada/!!!", "/", "/home/ada/   ", "/home/ada/日本"] {
            let name = crate::git::standalone_agent_title("", Path::new(path));
            assert!(
                crate::git::is_valid_agent_name(&name),
                "{path} produced {name:?}"
            );
        }
    }

    /// A standalone agent creates no branch, but its name follows the same
    /// rules as every other agent's, and the server holds it to them, so a
    /// client that skips the input field's rules (the command line) cannot
    /// create one with a name the field would never let through.
    #[test]
    fn a_typed_name_is_held_to_the_agent_naming_rules() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let create = |name: &str| WireCommand::CreateStandaloneAgent {
            folder: folder.path().to_string_lossy().to_string(),
            name: name.to_string(),
            provider: None,
        };
        let message = match engine.apply_wire(create("Sort the downloads!")) {
            Ok(_) => panic!("an invalid name must be refused"),
            Err(err) => err.to_string(),
        };
        assert_eq!(
            message,
            crate::git::invalid_agent_name_refusal("Sort the downloads!").plain(),
            "with the sentence every other create refuses an invalid name with"
        );
        assert!(
            engine.apply_wire(create("sort-downloads")).is_ok(),
            "a valid name is accepted"
        );
    }

    /// Hiding the buttons is not an answer when the same action is an HTTP
    /// route: a standalone agent's id must not be able to reach a real push in
    /// the user's folder from a command line. Every branch-identity command
    /// refuses it on the server, with a purposeful sentence rather than an
    /// accidental git error about a repository nobody named.
    #[test]
    fn the_branch_identity_commands_refuse_a_standalone_agent_on_the_server() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_standalone_session("sa1", "/home/someone/notes"));

        for command in [
            WireCommand::Push {
                session_id: "sa1".to_string(),
            },
            WireCommand::Pull {
                session_id: "sa1".to_string(),
            },
            WireCommand::ForkSession {
                session_id: "sa1".to_string(),
                name: "copy".to_string(),
            },
        ] {
            let label = format!("{command:?}");
            let message = match engine.wire_to_command(command) {
                Err(err) => err.to_string(),
                Ok(_) => panic!("{label} must be refused for a standalone agent"),
            };
            assert!(message.contains("standalone agent"), "{label}: {message:?}");
            assert!(message.contains("no branch"), "{label}: {message:?}");
            // A refusal with no way forward is where a user gets stuck.
            assert!(
                message.contains("as a project"),
                "{label} must point somewhere: {message:?}"
            );
        }
    }

    /// The changes routes are FOLDER driven, not agent driven: they work in a
    /// standalone agent's folder when it is a repository, and refuse when it is
    /// not, saying why in the folder's own terms.
    #[test]
    fn the_changes_routes_follow_the_folder_and_not_the_agent() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().unwrap();
        engine.sessions.push(sample_standalone_session(
            "sa1",
            &repo.path().to_string_lossy(),
        ));

        // Unprobed: quiet, and no mutation on a guess.
        let message = match engine.wire_to_command(WireCommand::StageFile {
            session_id: "sa1".to_string(),
            path: "a.txt".to_string(),
        }) {
            Err(err) => err.to_string(),
            Ok(_) => panic!("a folder dux has not classified must not be staged into"),
        };
        assert!(message.contains("still looking"), "{message:?}");

        // A real repository: staging is ordinary work again.
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::WorkingRepo);
        assert!(
            engine
                .wire_to_command(WireCommand::StageFile {
                    session_id: "sa1".to_string(),
                    path: "a.txt".to_string(),
                })
                .is_ok(),
            "a standalone agent pointed at a repository gets a real changes panel"
        );
    }

    /// A directory two agents share is preserved, and "share" is decided on
    /// CANONICAL paths.
    ///
    /// This is the one guard between "delete agent A and remove its worktree"
    /// and destroying a directory another agent is running in. The worktree
    /// manager's occupancy check compares canonically; this one compared the
    /// stored strings, so a standalone agent reaching the same directory by a
    /// different spelling was invisible to it and the removal went ahead with
    /// the `--force` flag.
    #[test]
    fn a_shared_directory_is_preserved_even_when_the_other_agent_spells_it_differently() {
        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        // The same directory, reached through a symlink.
        let link = tmp.path().join("link-to-wt");
        std::os::unix::fs::symlink(&worktree, &link).unwrap();

        engine
            .projects
            .push(sample_project("p1", repo.to_string_lossy().as_ref()));
        let mut managed = sample_session("s1", "p1", "feat");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine.sessions.push(managed);
        engine
            .sessions
            .push(sample_standalone_session("sa1", &link.to_string_lossy()));

        let outcome = match crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        ) {
            Ok(Some(outcome)) => outcome,
            other => panic!("the delete must proceed, got {:?}", other.is_ok()),
        };
        assert!(
            matches!(outcome.removal, WorktreeRemoval::SkippedForSiblings),
            "the directory is occupied by another agent, so it must be preserved"
        );
        assert!(
            worktree.exists(),
            "and it must still be on disk: another agent is running in it"
        );
    }

    /// THE PIN. Deleting a standalone agent removes dux's record of it and
    /// nothing else, and the message says so in as many words. Nothing about
    /// worktrees, nothing about branches, and above all no claim that anything
    /// on disk was removed.
    #[test]
    fn deleting_a_standalone_agent_says_the_folder_was_left_alone() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let folder_path = folder.path().to_string_lossy().to_string();
        engine
            .sessions
            .push(sample_standalone_session("sa1", &folder_path));

        let outcome = match crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "sa1",
            crate::engine::WorktreeOnDelete::Keep,
            None,
        ) {
            Ok(Some(outcome)) => outcome,
            Ok(None) => panic!("the session existed"),
            Err(err) => panic!("delete must succeed: {err}"),
        };
        let message = delete_session_status_message(
            &DeleteReportFacts::from_finish_outcome(&outcome.finish),
            &outcome.removal,
        );

        assert!(
            message.contains("folder"),
            "the message must name what was left alone, got {message:?}"
        );
        // The words are judged with the folder's own path taken out: the
        // temporary directory may live anywhere, a path naming a worktree
        // included.
        let words = message
            .to_string()
            .replace(&folder_path, "")
            .replace(&crate::home_path::shorten_home(folder.path()), "")
            .to_lowercase();
        assert!(
            !words.contains("worktree"),
            "a standalone agent has no worktree to mention, got {message:?}"
        );
        assert!(!words.contains("branch"), "nor a branch, got {message:?}");
        assert!(
            folder.path().exists(),
            "and the folder itself must still be there"
        );
    }

    /// Asking for the worktree to be removed on a standalone id is refused out
    /// loud. It is never quietly ignored: silent success theater about a
    /// destructive request is how a user comes to believe dux cleaned
    /// something up.
    #[test]
    fn asking_to_delete_a_standalone_agents_folder_is_refused_not_ignored() {
        let (mut engine, _tmp) = test_engine();
        let folder = tempfile::tempdir().unwrap();
        let folder_path = folder.path().to_string_lossy().to_string();
        engine
            .sessions
            .push(sample_standalone_session("sa1", &folder_path));

        let message = match crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "sa1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        ) {
            Err(err) => err.to_string(),
            Ok(_) => panic!("a destructive request dux will not honour must be refused"),
        };
        assert!(message.contains("standalone agent"), "got {message:?}");
        assert!(
            message.contains("never"),
            "the refusal must state the rule, got {message:?}"
        );
        assert!(
            engine.sessions.iter().any(|s| s.id == "sa1"),
            "and change nothing"
        );
        assert!(folder.path().exists());
    }

    /// The web's delete line must account for BOTH branches the removal
    /// targets: the agent's branch and, for a drifted agent, the second branch
    /// it was born on.
    #[test]
    fn delete_message_names_the_branch_and_the_drifted_original() {
        fn message(branch: &str, initial: &str, branches: crate::git::RemoveResult) -> String {
            let mut session = sample_session("s1", "p1", branch);
            session.title = Some("agent-one".to_string());
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .initial_branch = initial.to_string();
            let outcome = FinishDeleteSessionOutcome {
                session,
                project: None,
                other_sessions_on_worktree: false,
                project_still_has_sessions: false,
            };
            delete_session_status_message(
                &DeleteReportFacts::from_finish_outcome(&outcome),
                &WorktreeRemoval::Performed {
                    branches: crate::engine::RemovedBranches::Deleted(branches),
                },
            )
            .to_string()
        }

        // No drift: one branch, named.
        assert_eq!(
            message("feat", "feat", crate::git::RemoveResult::default()),
            "Deleted claude agent \"agent-one\", removed its worktree and deleted its branch \"feat\"."
        );
        // Drifted: the birth branch went too, and the line says so.
        assert_eq!(
            message(
                "drifted",
                "born-here",
                crate::git::RemoveResult {
                    branch: crate::git::BranchDeletion::Deleted,
                    initial_branch: Some(crate::git::BranchDeletion::Deleted),
                },
            ),
            "Deleted claude agent \"agent-one\", removed its worktree and deleted its branch \
             \"drifted\". Its original branch \"born-here\" was deleted too."
        );
        // Neither branch was dux's to delete: the message must not claim it did.
        assert_eq!(
            message(
                "drifted",
                "born-here",
                crate::git::RemoveResult {
                    branch: crate::git::BranchDeletion::AlreadyGone,
                    initial_branch: Some(crate::git::BranchDeletion::AlreadyGone),
                },
            ),
            "Deleted claude agent \"agent-one\" and removed its worktree. Its branch \"drifted\" was \
             already gone. Its original branch \"born-here\" was already gone."
        );
    }

    /// The keep path: the worktree went and the branches stayed. The message
    /// must name every kept branch, say why each one was kept, and hand over
    /// `git branch -D`, because once the worktree is gone no dux surface can
    /// reach the branch.
    #[test]
    fn delete_message_names_every_branch_it_deliberately_kept() {
        fn message(
            branch: &str,
            initial: &str,
            provenance: crate::model::BranchProvenance,
        ) -> String {
            let mut session = sample_session("s1", "p1", branch);
            session.title = Some("agent-one".to_string());
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .initial_branch = initial.to_string();
            let outcome = FinishDeleteSessionOutcome {
                session,
                project: None,
                other_sessions_on_worktree: false,
                project_still_has_sessions: false,
            };
            delete_session_status_message(
                &DeleteReportFacts::from_finish_outcome(&outcome),
                &WorktreeRemoval::Performed {
                    branches: crate::engine::RemovedBranches::Kept(
                        crate::model::BranchKeptReason::NotDuxs(provenance),
                    ),
                },
            )
            .to_string()
        }

        assert_eq!(
            message(
                "develop",
                "develop",
                crate::model::BranchProvenance::AttachedExisting
            ),
            "Deleted claude agent \"agent-one\" and removed its worktree. Its branch \"develop\" \
             existed before this agent and was kept. Delete it yourself with \
             git branch -D 'develop' if you no longer need it."
        );
        // Drifted: two branches survive, and "existed before this agent" is
        // false of the one the drift created, so each gets its own reason.
        assert_eq!(
            message(
                "feature-x",
                "develop",
                crate::model::BranchProvenance::AttachedExisting
            ),
            "Deleted claude agent \"agent-one\" and removed its worktree. Its branch \"feature-x\" \
             was created inside this agent's worktree and was kept, and its branch \
             \"develop\" existed before this agent and was kept. Delete either yourself \
             with git branch -D 'feature-x' or git branch -D 'develop' if you no longer \
             need them."
        );
        // An adopted agent's branch came with the worktree, which is a different
        // sentence from "existed before this agent".
        assert_eq!(
            message("main", "main", crate::model::BranchProvenance::Adopted),
            "Deleted claude agent \"agent-one\" and removed its worktree. Its branch \"main\" \
             came with the worktree this agent adopted and was kept. Delete it yourself \
             with git branch -D 'main' if you no longer need it."
        );
    }

    #[test]
    fn wire_status_without_scope_field_deserializes_to_all() {
        // An older peer / the TUI emits a status JSON with no `scope` key; the
        // `#[serde(default)]` must fill in `StatusScope::All` (broadcast) so the
        // status still reaches every client exactly as before scoping existed.
        let json = r#"{"tone":"info","message":"Committed."}"#;
        let status: WireStatus = serde_json::from_str(json).expect("deserialize");
        assert_eq!(status.scope, StatusScope::All);
        assert_eq!(status.tone, "info");
        assert_eq!(status.message, "Committed.");
        assert_eq!(status.key, None);

        let scoped = WireStatus::new("busy", "Pushing…")
            .with_scope(StatusScope::Connection("conn-7".to_string()));
        let round: WireStatus =
            serde_json::from_str(&serde_json::to_string(&scoped).expect("serialize"))
                .expect("deserialize");
        assert_eq!(round.scope, StatusScope::Connection("conn-7".to_string()));
    }

    #[test]
    fn wire_command_deserializes_from_json_envelope() {
        let json = r#"{"command":"stage_file","args":{"session_id":"s1","path":"a.txt"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::StageFile {
                session_id: "s1".to_string(),
                path: "a.txt".to_string()
            }
        );
    }

    /// The quiet flag is per surface, and the wire carries the WEB half alone
    /// under the `quiet` name the browser has always read.
    #[test]
    fn the_quiet_flag_is_per_surface_and_the_wire_carries_the_web_half() {
        let tui_only = WireStatus::from_update(
            &StatusUpdate::info("terminal-quiet").quiet_on(QuietSurfaces::TUI),
        );
        assert!(
            !tui_only.quiet_on.web,
            "a status quiet on the terminal UI still reaches the web"
        );
        assert!(tui_only.quiet_on.tui);
        let json = serde_json::to_value(&tui_only).expect("serialize");
        assert_eq!(
            json.get("quiet"),
            None,
            "a status the web shows carries no quiet field at all"
        );

        let web_only =
            WireStatus::from_update(&StatusUpdate::info("web-quiet").quiet_on(QuietSurfaces::WEB));
        assert!(web_only.quiet_on.web);
        assert!(
            !web_only.quiet_on.tui,
            "a status quiet on the web still reaches the status line"
        );
        let json = serde_json::to_value(&web_only).expect("serialize");
        assert_eq!(
            json.get("quiet").and_then(serde_json::Value::as_bool),
            Some(true)
        );

        let round_tripped: WireStatus = serde_json::from_value(json).expect("deserialize");
        assert_eq!(round_tripped, web_only);

        // Reading the wire back: the boolean is the web half alone, and an
        // absent key is a status both surfaces show.
        let parsed: WireStatus =
            serde_json::from_str(r#"{"tone":"info","message":"hi","quiet":true}"#)
                .expect("deserialize an explicit quiet");
        assert_eq!(parsed.quiet_on, QuietSurfaces::WEB);

        let parsed: WireStatus = serde_json::from_str(r#"{"tone":"info","message":"hi"}"#)
            .expect("deserialize with no quiet key");
        assert_eq!(parsed.quiet_on, QuietSurfaces::LOUD);

        let parsed: WireStatus =
            serde_json::from_str(r#"{"tone":"info","message":"hi","quiet":false}"#)
                .expect("deserialize an explicit false");
        assert_eq!(parsed.quiet_on, QuietSurfaces::LOUD);
    }

    #[test]
    fn wire_delete_terminal_deserializes() {
        let json = r#"{"command":"delete_terminal","args":{"terminal_id":"term-1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::DeleteTerminal {
                terminal_id: "term-1".to_string(),
                force: false,
            }
        );
    }

    #[test]
    fn wire_statuses_report_a_terminal_close_by_its_busy_alone() {
        let busy = StatusUpdate::busy("Closing Terminal 1…").with_key("close-pty:term-1");
        let r = EventReaction::Multi(vec![
            EventReaction::Status(busy),
            EventReaction::DeleteTerminalView(Box::new(DeleteTerminalView {
                terminal_id: "term-1".to_string(),
            })),
        ]);
        let s = wire_statuses_from_reaction(&r);
        assert_eq!(s.len(), 1, "the view says nothing of its own: {s:?}");
        assert_eq!(s[0].tone, "busy");
        assert_eq!(s[0].key.as_deref(), Some("close-pty:term-1"));
        assert!(
            !s[0].quiet_on.web,
            "closing a terminal is destructive, so the browser is told in words"
        );
        let single = wire_status_from_reaction(&r).expect("the same answer, singly");
        assert_eq!(single.key.as_deref(), Some("close-pty:term-1"));
    }

    #[test]
    fn wire_to_command_resolves_worktree_from_session() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let cmd = engine
            .wire_to_command(WireCommand::StageFile {
                session_id: "s1".to_string(),
                path: "a.txt".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::StageFile {
                worktree_path,
                path,
            } => {
                assert_eq!(worktree_path, Path::new("/tmp/s1-worktree"));
                assert_eq!(path, "a.txt");
            }
            _ => panic!("expected Command::StageFile variant"),
        }
    }

    #[test]
    fn wire_discard_file_deserializes() {
        let json = r#"{"command":"discard_file","args":{"session_id":"s1","path":"a.txt"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::DiscardFile {
                session_id: "s1".to_string(),
                path: "a.txt".to_string()
            }
        );
    }

    /// Build a session whose worktree points at a real temp git repo so the
    /// discard classifier can run `git status` against it.
    fn session_in_repo(id: &str, repo: &Path) -> AgentSession {
        let mut s = sample_session(id, "p1", "feat");
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.to_string_lossy().into_owned();
        s
    }

    /// Drive a wire discard to its final: the command, the keyed busy it
    /// answers with, and the final the worker sends.
    fn wire_discard(engine: &mut Engine, path: &str) -> StatusUpdate {
        let command = engine
            .wire_to_command(WireCommand::DiscardFile {
                session_id: "s1".to_string(),
                path: path.to_string(),
            })
            .expect("reconstruct");
        assert!(matches!(command, Command::DiscardFileLive { .. }));
        let crate::engine::EventReaction::Status(busy) = engine.apply(command).expect("apply")
        else {
            panic!("expected a busy status")
        };
        assert_eq!(busy.tone, crate::statusline::StatusTone::Busy);
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the discard reports");
            let done = matches!(event, crate::worker::WorkerEvent::StatusOpCompleted { .. });
            let reaction = engine.process_worker_event(event);
            if done {
                match reaction {
                    crate::engine::EventReaction::Status(update) => return update,
                    _ => panic!("expected the discard's final"),
                }
            }
        }
    }

    #[test]
    fn wire_discard_deletes_an_untracked_file_classified_on_the_worker() {
        // init_repo leaves a.txt untracked (never committed).
        let repo = init_repo();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let done = wire_discard(&mut engine, "a.txt");
        assert_eq!(
            done.tone,
            crate::statusline::StatusTone::Info,
            "{}",
            done.message
        );
        assert!(
            done.message.contains("Deleted untracked file"),
            "{}",
            done.message
        );
        assert!(!repo.path().join("a.txt").exists());
    }

    /// A path that climbs out of an untracked folder is not a file inside it,
    /// so the wire never turns it into a discard: `node_modules/..` would have
    /// been the whole worktree.
    #[test]
    fn wire_to_command_discard_refuses_a_path_climbing_out_of_a_folder() {
        let repo = init_repo_with_commit();
        std::fs::create_dir_all(repo.path().join("node_modules")).expect("folder");
        std::fs::write(repo.path().join("node_modules/x.js"), "x\n").expect("file");
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        for path in [
            "node_modules/..",
            "node_modules/../a.txt",
            "node_modules/./x.js",
        ] {
            assert!(
                engine
                    .wire_to_command(WireCommand::DiscardFile {
                        session_id: "s1".to_string(),
                        path: path.to_string(),
                    })
                    .is_err(),
                "{path:?} must be refused"
            );
        }
        assert!(repo.path().join("a.txt").exists());
        assert!(repo.path().join(".git").exists());
    }

    #[test]
    fn wire_discard_restores_a_modified_tracked_file() {
        // init_repo_with_commit commits a.txt; modify it so it has an unstaged
        // (tracked) change.
        let repo = init_repo_with_commit();
        let committed = std::fs::read_to_string(repo.path().join("a.txt")).expect("read");
        std::fs::write(repo.path().join("a.txt"), "changed\n").expect("modify file");
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let done = wire_discard(&mut engine, "a.txt");
        assert_eq!(
            done.tone,
            crate::statusline::StatusTone::Info,
            "{}",
            done.message
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).expect("read"),
            committed,
            "a modified tracked file is restored, never deleted"
        );
    }

    #[test]
    fn wire_discard_refuses_a_staged_file_in_its_final() {
        // Commit a.txt, modify it, then STAGE the modification: it is now purely
        // staged with no remaining working-tree change. The TUI blocks this.
        let repo = init_repo_with_commit();
        std::fs::write(repo.path().join("a.txt"), "staged change\n").expect("modify file");
        let ok = crate::git::test_support::git_command()
            .args(["add", "a.txt"])
            .current_dir(repo.path())
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git add failed");
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let done = wire_discard(&mut engine, "a.txt");
        // Mirrors the TUI's "Unstage the file first to discard changes." copy.
        assert_eq!(done.tone, crate::statusline::StatusTone::Error);
        assert!(
            done.message
                .contains("Unstage the file first to discard changes."),
            "got: {}",
            done.message
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("a.txt")).expect("read"),
            "staged change\n",
            "nothing was touched"
        );
    }

    #[test]
    fn wire_discard_refuses_an_unchanged_file_in_its_final() {
        // a.txt is committed and clean: nothing to discard.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let done = wire_discard(&mut engine, "a.txt");
        assert_eq!(done.tone, crate::statusline::StatusTone::Error);
        assert!(
            done.message.contains("No unstaged changes to discard"),
            "got: {}",
            done.message
        );
        assert!(repo.path().join("a.txt").exists());
    }

    #[test]
    fn wire_pull_deserializes() {
        let json = r#"{"command":"pull","args":{"session_id":"s1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::Pull {
                session_id: "s1".to_string()
            }
        );
    }

    #[test]
    fn wire_to_command_pull_resolves_worktree() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let cmd = engine
            .wire_to_command(WireCommand::Pull {
                session_id: "s1".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::Pull {
                repo_path,
                target: PullTarget::Session,
                ..
            } => {
                assert_eq!(repo_path, Path::new("/tmp/s1-worktree"));
            }
            _ => panic!("expected Command::Pull variant with Session target"),
        }
    }

    /// A push or pull of an agent's branch that something else holds is
    /// declined as in the way: a removal claiming the worktree, or a pull of it
    /// already running.
    #[test]
    fn a_push_or_pull_something_holds_is_not_made_as_in_the_way() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let removal = engine.worktree_ops().announce_removal(repo.path());
        for command in [
            WireCommand::Push {
                session_id: "s1".to_string(),
            },
            WireCommand::Pull {
                session_id: "s1".to_string(),
            },
        ] {
            let outcome = engine.apply_wire(command.clone()).expect("apply_wire");
            assert_eq!(
                outcome.not_made,
                Some(NotMade::InTheWay),
                "{command:?}: {:?}",
                outcome.status
            );
        }
        drop(removal);

        engine.mark_in_flight(InFlightKey::Pull(
            repo.path().to_string_lossy().into_owned(),
        ));
        let outcome = engine
            .apply_wire(WireCommand::Pull {
                session_id: "s1".to_string(),
            })
            .expect("apply_wire");
        assert_eq!(
            outcome.not_made,
            Some(NotMade::InTheWay),
            "{:?}",
            outcome.status
        );
    }

    /// A pull of an agent's branch refused because a pull dux follows under a
    /// record is already running names that record.
    #[test]
    fn a_pull_refused_behind_a_followed_pull_names_its_record() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(session_in_repo("s1", repo.path()));
        let pull = || WireCommand::Pull {
            session_id: "s1".to_string(),
        };
        let first = engine
            .apply_wire_recorded(pull(), crate::operations::OperationKind::AgentPull)
            .expect("the first pull starts");
        assert_eq!(first.not_made, None, "{:?}", first.status);
        let running = first.operation_id.expect("the first pull's record");

        let second = engine
            .apply_wire_recorded(pull(), crate::operations::OperationKind::AgentPull)
            .expect("apply_wire");
        assert_eq!(
            second.not_made,
            Some(NotMade::HeldBy { operation: running }),
            "{:?}",
            second.status
        );
    }

    #[test]
    fn wire_pull_project_deserializes() {
        let json = r#"{"command":"pull_project","args":{"project_id":"p1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::PullProject {
                project_id: "p1".to_string()
            }
        );
    }

    #[test]
    fn wire_rerun_startup_command_deserializes() {
        let json = r#"{"command":"rerun_startup_command","args":{"session_id":"s1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::RerunStartupCommand {
                session_id: "s1".to_string()
            }
        );
    }

    #[test]
    fn wire_rerun_startup_command_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::RerunStartupCommand {
                session_id: "ghost".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn wire_rerun_startup_command_without_startup_command_errors() {
        let (mut engine, _tmp) = test_engine();
        // sample_project has startup_command = None.
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let err = engine
            .apply_wire(WireCommand::RerunStartupCommand {
                session_id: "s1".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string().contains("does not have a startup command"),
            "err: {err}"
        );
        assert_eq!(chip_names(&err), ["p1-name"], "the project is a chip");
    }

    /// The names a refusal carries as chips, as the web draws them.
    fn chip_names(err: &anyhow::Error) -> Vec<String> {
        crate::answer::reason_of(err)
            .segments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|segment| match segment {
                crate::prose::ProseSegment::Name { name, .. } => Some(name),
                crate::prose::ProseSegment::Text(_) => None,
            })
            .collect()
    }

    /// A rerun while the previous run is still going is refused with a
    /// sentence instead of running the same provisioning twice in one worktree,
    /// and the claim is taken on the engine thread, so no second request can
    /// slip in before the first run's worker starts.
    #[test]
    fn wire_rerun_startup_command_refuses_a_second_run_while_one_is_going() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let mut project = sample_project("p1", "/repo");
        project.startup_command = Some("touch started; sleep 1".to_string());
        engine.projects.push(project);
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().into_owned();
        engine.sessions.push(session);
        let rerun = WireCommand::RerunStartupCommand {
            session_id: "s1".to_string(),
        };

        engine
            .apply_wire(rerun.clone())
            .expect("the first run starts");
        // A run writes its log into the engine's directory, which is removed
        // when the test ends, so the test waits for the runs even when it fails.
        let _runs_ended = crate::engine::test_support::StartupRunEnded::new(&engine, "s1");
        let err = engine
            .apply_wire(rerun.clone())
            .map(|_| ())
            .expect_err("a second run is refused while the first is going");
        assert!(err.to_string().contains("is still running"), "err: {err}");

        // Once the first has finished, a rerun is accepted again.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while engine.process_registry.startup_running("s1") {
            assert!(std::time::Instant::now() < deadline, "the run never ended");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        engine.apply_wire(rerun).expect("a later run starts");
    }

    /// A rerun whose environment cannot be resolved is refused before
    /// anything is claimed or started.
    #[test]
    fn wire_rerun_startup_command_refuses_an_environment_it_cannot_resolve() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let mut project = sample_project("p1", "/repo");
        project.startup_command = Some("touch started".to_string());
        project.env.insert("BROKEN".to_string(), "x$".to_string());
        engine.projects.push(project);
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().into_owned();
        engine.sessions.push(session);

        let err = engine
            .apply_wire(WireCommand::RerunStartupCommand {
                session_id: "s1".to_string(),
            })
            .map(|_| ())
            .expect_err("the rerun is refused");

        assert!(
            err.to_string()
                .starts_with("dux did not rerun the startup command: environment variable BROKEN"),
            "{err}"
        );
        assert!(!engine.process_registry.startup_running("s1"));
        assert!(!worktree.path().join("started").exists());
    }

    #[test]
    fn wire_rerun_startup_command_runs_and_reports_busy_then_final() {
        let (mut engine, _tmp) = test_engine();
        // A real worktree directory the command can `cd` into.
        let worktree = tempfile::tempdir().expect("worktree dir");
        let made = crate::git::test_support::git_command()
            .args(["init", "-q"])
            .arg(worktree.path())
            .output()
            .expect("git init runs");
        assert!(made.status.success(), "{made:?}");
        let mut project = sample_project("p1", "/repo");
        project.startup_command = Some("printf hi".to_string());
        engine.projects.push(project);
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().into_owned();
        engine.sessions.push(session);

        // The dispatch returns the pending Busy immediately.
        let outcome = engine
            .apply_wire(WireCommand::RerunStartupCommand {
                session_id: "s1".to_string(),
            })
            .expect("dispatch ok");
        let busy = outcome.status.expect("a busy status");
        assert!(
            busy.message.contains("Rerunning startup command"),
            "busy: {}",
            busy.message
        );

        // The off-thread run finishes and ships its keyed final via StatusOpCompleted.
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("status-op completion event");
        match event {
            crate::worker::WorkerEvent::StatusOpCompleted { resolved } => {
                // Same key correlates the busy and its final.
                assert_eq!(resolved.key, busy.key.expect("busy carries a key"));
            }
            _ => panic!("expected a StatusOpCompleted worker event"),
        }

        // The run wrote a log file under the agent's startup-command-log dir.
        let logs = crate::startup::list_agent_logs(&engine.paths, "p1", "s1").expect("list logs");
        assert!(
            !logs.is_empty(),
            "expected a startup command log to be written"
        );
    }

    #[test]
    fn wire_to_command_pull_project_mirrors_tui_refresh() {
        // sample_project("p1", "/repo") has leading_branch Some("main") and
        // name "p1-name"; the constructed Pull must target the project's source
        // checkout path with PullTarget::Project and the TUI's exact messages.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let cmd = engine
            .wire_to_command(WireCommand::PullProject {
                project_id: "p1".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::Pull {
                repo_path,
                target,
                busy_message,
                already_running_message,
            } => {
                assert_eq!(repo_path, Path::new("/repo"));
                match target {
                    PullTarget::Project {
                        project_id,
                        project_name,
                        leading_branch,
                    } => {
                        assert_eq!(project_id, "p1");
                        assert_eq!(project_name, "p1-name");
                        assert_eq!(leading_branch.as_deref(), Some("main"));
                    }
                    PullTarget::Session => panic!("expected PullTarget::Project"),
                }
                assert_eq!(
                    busy_message,
                    "Refreshing project \"p1-name\" from remote\u{2026}"
                );
                assert_eq!(
                    already_running_message,
                    "Project refresh already in progress for \"p1-name\". Wait for the current pull to finish."
                );
            }
            _ => panic!("expected Command::Pull variant with Project target"),
        }
    }

    #[test]
    fn wire_to_command_pull_project_unknown_project_errors() {
        let (engine, _tmp) = test_engine();
        let err = engine
            .wire_to_command(WireCommand::PullProject {
                project_id: "ghost".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown project"), "err: {err}");
    }

    #[test]
    fn wire_to_command_pull_project_path_missing_errors() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/repo");
        project.path_missing = true;
        engine.projects.push(project);
        let err = engine
            .wire_to_command(WireCommand::PullProject {
                project_id: "p1".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        // Mirrors the TUI's `refresh_selected_project` path_missing warning.
        assert!(
            err.to_string()
                .contains("Cannot refresh: path not found for \"p1-name\""),
            "err: {err}"
        );
        assert_eq!(chip_names(&err), ["p1-name"], "the project is a chip");
    }

    /// A project pull takes the project folder's lock, shared with "Check out
    /// default branch" and "Change base branch": while it runs, each of the
    /// three is refused with an ordinary warning naming the pull, and the
    /// pull's completion hands the folder back.
    #[test]
    fn apply_wire_pull_project_holds_the_folder_against_the_other_folder_switches() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        let first = engine
            .apply_wire(WireCommand::PullProject {
                project_id: "p1".to_string(),
            })
            .expect("first project pull");
        assert!(
            first.status.is_none(),
            "first pull busy is async, not a synchronous outcome: {:?}",
            first.status
        );
        assert_eq!(
            engine.project_folder_action("/repo"),
            Some(crate::engine::ProjectFolderAction::Pull)
        );

        for command in [
            WireCommand::PullProject {
                project_id: "p1".to_string(),
            },
            WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            },
            WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".to_string(),
                branch: "develop".to_string(),
            },
        ] {
            let refused = engine
                .apply_wire(command.clone())
                .expect("a refusal is a status, not an error");
            let status = refused.status.expect("the refusal");
            assert_eq!(status.tone, "warning", "{command:?}");
            assert_eq!(
                status.message,
                "dux is already pulling for project \"p1-name\". Wait for it to finish; its \
                 result will say where the project's worktrees branch from.",
                "{command:?}"
            );
        }
        assert!(
            engine.pending_web_checkout_ops.is_empty(),
            "the refused checkout must not start its chain"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the pull worker answers");
            let done = matches!(event, WorkerEvent::PullCompleted { .. });
            engine.process_worker_event(event);
            if done {
                break;
            }
        }
        assert_eq!(
            engine.project_folder_action("/repo"),
            None,
            "the pull's completion releases the folder"
        );
    }

    #[test]
    fn wire_to_command_unknown_session_errors() {
        let (engine, _tmp) = test_engine();
        let result = engine.wire_to_command(WireCommand::Push {
            session_id: "ghost".to_string(),
        });
        let err = result.map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn apply_wire_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::Push {
                session_id: "ghost".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    fn init_repo() -> crate::test_scratch::ScratchDir {
        let dir = crate::test_scratch::ScratchDir::new();
        let run = |args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "hello\n").expect("write file");
        dir
    }

    #[test]
    fn wire_delete_session_deserializes() {
        let json =
            r#"{"command":"delete_session","args":{"session_id":"s1","delete_worktree":true}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::DeleteSession {
                branches: None,
                session_id: "s1".to_string(),
                delete_worktree: true,
                delete_branch: None,
                delete_folder: None,
            },
            "an absent branch answer must mean nobody was asked, not \"keep it\": that is what \
             keeps a caller written before the checkbox existed behaving as it always did"
        );
    }

    #[test]
    fn wire_delete_session_carries_an_explicit_branch_answer() {
        for (json_value, expected) in [("true", Some(true)), ("false", Some(false))] {
            let json = format!(
                r#"{{"command":"delete_session","args":{{"session_id":"s1","delete_worktree":true,"delete_branch":{json_value}}}}}"#
            );
            let cmd: WireCommand = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(
                cmd,
                WireCommand::DeleteSession {
                    branches: None,
                    session_id: "s1".to_string(),
                    delete_worktree: true,
                    delete_branch: expected,
                    delete_folder: None,
                }
            );
        }
    }

    #[test]
    fn wire_persist_global_env_deserializes() {
        let json = r#"{"command":"persist_global_env","args":{"env":{"FOO":"bar"}}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        match cmd {
            WireCommand::PersistGlobalEnv { env, .. } => {
                assert_eq!(env.get("FOO").map(String::as_str), Some("bar"));
            }
            _ => panic!("expected WireCommand::PersistGlobalEnv variant"),
        }
    }

    #[test]
    fn wire_update_project_provider_deserializes() {
        let json = r#"{"command":"update_project_provider","args":{"project_id":"p1","provider":"codex"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::UpdateProjectProvider {
                project_id: "p1".to_string(),
                provider: Some("codex".to_string()),
            }
        );
    }

    #[test]
    fn wire_update_project_auto_reopen_deserializes() {
        let json = r#"{"command":"update_project_auto_reopen","args":{"project_id":"p1","auto_reopen_agents":true}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::UpdateProjectAutoReopen {
                project_id: "p1".to_string(),
                auto_reopen_agents: Some(true),
            }
        );
    }

    #[test]
    fn wire_update_project_startup_command_deserializes() {
        let json = r#"{"command":"update_project_startup_command","args":{"project_id":"p1","startup_command":"echo hi"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::UpdateProjectStartupCommand {
                project_id: "p1".to_string(),
                startup_command: Some("echo hi".to_string()),
            }
        );
    }

    #[test]
    fn wire_change_project_env_deserializes() {
        let json = r#"{"command":"change_project_env","args":{"project_id":"p1","changes":{"FOO":"bar","GONE":null}}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        match cmd {
            WireCommand::ChangeProjectEnv {
                project_id,
                changes,
            } => {
                assert_eq!(project_id, "p1");
                assert_eq!(
                    changes,
                    BTreeMap::from([
                        ("FOO".to_string(), Some("bar".to_string())),
                        ("GONE".to_string(), None),
                    ])
                );
            }
            _ => panic!("expected WireCommand::ChangeProjectEnv variant"),
        }
    }

    #[test]
    fn wire_reload_config_deserializes_with_empty_args_object() {
        // The frontend sends `args: {}` through the generic command envelope, and
        // the server always re-includes the `args` key when reconstructing the
        // envelope. The empty struct variant deserializes from that map form. (A
        // true unit variant would reject the `args:{}` map; the empty struct
        // variant requires the `args` key, which is exactly what the wire carries.)
        let json = r#"{"command":"reload_config","args":{}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(cmd, WireCommand::ReloadConfig {});
    }

    #[test]
    fn wire_recover_config_deserializes_with_empty_args_object() {
        let json = r#"{"command":"recover_config","args":{}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(cmd, WireCommand::RecoverConfig {});
    }

    #[test]
    fn wire_set_changes_pane_visible_deserializes() {
        let json = r#"{"command":"set_changes_pane_visible","args":{"visible":false}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(cmd, WireCommand::SetChangesPaneVisible { visible: false });
    }

    #[test]
    fn apply_wire_set_changes_pane_visible_persists() {
        let (mut engine, _tmp) = test_engine();
        assert!(engine.config.ui.show_changes_pane);

        // Toggle off: the write is lazy (fire-and-forget via config_writer).
        engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .expect("apply set_changes_pane_visible");
        assert!(
            !engine.config.ui.show_changes_pane,
            "in-memory value must flip immediately"
        );

        // Flush the lazy queue and verify the change reached disk.
        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains("show_changes_pane = false"),
            "flushed config must contain show_changes_pane = false, got:\n{disk}"
        );

        // Toggle back on: in-memory must flip again.
        engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: true })
            .expect("apply toggle back");
        assert!(
            engine.config.ui.show_changes_pane,
            "in-memory value must flip back"
        );

        // Idempotent: repeating the same value is a no-op that still succeeds.
        engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: true })
            .expect("apply idempotent");
        assert!(engine.config.ui.show_changes_pane);
    }

    #[test]
    fn set_changes_pane_visible_hidden_message_points_at_reachable_controls() {
        // Hiding the pane unmounts it, and the pane's own actions menu with it,
        // so a hide message pointing at "the Changes actions menu" named a
        // control the user could no longer reach. The reopen affordances that
        // actually survive the hide are the header's show button and the
        // Preferences row; the message must name those and not the vanished
        // menu.
        let (mut engine, _tmp) = test_engine();
        let outcome = engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .expect("hide changes pane");
        let status = outcome.status.expect("a status message");
        assert_eq!(status.tone, "info");
        assert!(
            status.message.contains("show button in the header"),
            "hidden message must point at the header show button, got: {}",
            status.message
        );
        assert!(
            status.message.contains("Preferences"),
            "hidden message must point at Preferences, got: {}",
            status.message
        );
        assert!(
            !status.message.contains("Changes actions menu"),
            "hidden message must not point at the menu that vanished with the pane, got: {}",
            status.message
        );

        // The idempotent already-hidden branch answers a user staring at the
        // same paneless screen, so it needs the same reopen directions as the
        // hide itself.
        let repeat = engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .expect("hide again while already hidden");
        let repeat_status = repeat.status.expect("an already-hidden status");
        assert_eq!(repeat_status.tone, "info");
        assert!(
            repeat_status.message.contains("show button in the header"),
            "already-hidden message must point at the header show button, got: {}",
            repeat_status.message
        );
        assert!(
            repeat_status.message.contains("Preferences"),
            "already-hidden message must point at Preferences, got: {}",
            repeat_status.message
        );
    }

    /// Hiding the Changes pane from the browser stops the plain-folder watch,
    /// as the terminal UI's toggle does, and showing it again resumes it.
    #[test]
    fn a_web_changes_pane_toggle_stops_and_resumes_the_plain_folder_watch() {
        let (mut engine, tmp) = test_engine();
        let created =
            crate::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("the folder");
        let folder = created.path.to_string_lossy().into_owned();
        let mut session = crate::engine::test_support::sample_standalone_session("otter", &folder);
        session.workspace = crate::model::AgentWorkspace::Folder(crate::model::FolderWorkspace {
            folder_path: folder,
            origin: crate::model::FolderOrigin::CreatedByDux(created.identity),
        });
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .folder_repo_statuses
            .insert("otter".to_string(), crate::git::FolderRepoStatus::NoRepo);
        let _ = engine.set_watched_session(Some("otter"));
        let watched = |engine: &Engine| engine.watched_worktree_path();
        assert_eq!(watched(&engine).as_deref(), Some(created.path.as_path()));
        engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .expect("hide the pane");
        assert_eq!(
            watched(&engine),
            None,
            "hiding stops watching the dux-created plain folder"
        );
        engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: true })
            .expect("show the pane");
        assert_eq!(
            watched(&engine).as_deref(),
            Some(created.path.as_path()),
            "showing watches it again"
        );
    }

    #[test]
    fn a_settings_change_to_the_changes_pane_stops_and_resumes_the_plain_folder_watch() {
        let (mut engine, tmp) = test_engine();
        let created =
            crate::agent_folders::create_agent_folder(&tmp.path().join("agents"), "otter")
                .expect("the folder");
        let folder = created.path.to_string_lossy().into_owned();
        let mut session = crate::engine::test_support::sample_standalone_session("otter", &folder);
        session.workspace = crate::model::AgentWorkspace::Folder(crate::model::FolderWorkspace {
            folder_path: folder,
            origin: crate::model::FolderOrigin::CreatedByDux(created.identity),
        });
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .folder_repo_statuses
            .insert("otter".to_string(), crate::git::FolderRepoStatus::NoRepo);
        let _ = engine.set_watched_session(Some("otter"));
        assert_eq!(
            engine.watched_worktree_path().as_deref(),
            Some(created.path.as_path())
        );
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                show_changes_pane: Some(false),
                ..SettingsPatch::default()
            }))
            .expect("hide the pane");
        assert_eq!(
            engine.watched_worktree_path(),
            None,
            "hiding through Preferences stops watching the dux-created plain folder"
        );
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                show_changes_pane: Some(true),
                ..SettingsPatch::default()
            }))
            .expect("show the pane");
        assert_eq!(
            engine.watched_worktree_path().as_deref(),
            Some(created.path.as_path()),
            "showing through Preferences watches it again"
        );
    }

    #[test]
    fn wire_toggle_commands_deserialize() {
        for (json, expected) in [
            (
                r#"{"command":"toggle_randomized_pet_name_default","args":{}}"#,
                WireCommand::ToggleRandomizedPetNameDefault {},
            ),
            (
                r#"{"command":"toggle_pr_banner_position","args":{}}"#,
                WireCommand::TogglePrBannerPosition {},
            ),
            (
                r#"{"command":"toggle_github_integration","args":{}}"#,
                WireCommand::ToggleGithubIntegration {},
            ),
            (
                r#"{"command":"toggle_copy_on_select","args":{}}"#,
                WireCommand::ToggleCopyOnSelect {},
            ),
            (
                r#"{"command":"toggle_always_show_tab_strip","args":{}}"#,
                WireCommand::ToggleAlwaysShowTabStrip {},
            ),
            (
                r#"{"command":"toggle_hide_finished_pull_requests","args":{}}"#,
                WireCommand::ToggleHideFinishedPullRequests {},
            ),
            (
                r#"{"command":"toggle_tab_reaches_agent","args":{}}"#,
                WireCommand::ToggleTabReachesAgent {},
            ),
        ] {
            let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
            assert_eq!(cmd, expected);
        }
    }

    #[test]
    fn apply_wire_toggle_randomized_pet_name_default_flips_and_persists() {
        let (mut engine, _tmp) = test_engine();
        let start = engine.config.defaults.enable_randomized_pet_name_by_default;

        engine
            .apply_wire(WireCommand::ToggleRandomizedPetNameDefault {})
            .expect("apply toggle");
        assert_eq!(
            engine.config.defaults.enable_randomized_pet_name_by_default, !start,
            "in-memory value must flip immediately"
        );

        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains(&format!(
                "enable_randomized_pet_name_by_default = {}",
                !start
            )),
            "flushed config must carry the flipped value, got:\n{disk}"
        );

        // A second toggle returns to the starting value (the server owns state).
        engine
            .apply_wire(WireCommand::ToggleRandomizedPetNameDefault {})
            .expect("apply toggle back");
        assert_eq!(
            engine.config.defaults.enable_randomized_pet_name_by_default,
            start
        );
    }

    #[test]
    fn apply_wire_set_agent_sort_persists_valid_and_rejects_unknown() {
        let (mut engine, _tmp) = test_engine();
        assert_eq!(engine.config.ui.agent_sort, "active");

        // A valid mode is accepted and persisted.
        let outcome = engine
            .apply_wire(WireCommand::SetAgentSort {
                sort: "manual".to_string(),
            })
            .expect("apply set-agent-sort");
        assert_eq!(engine.config.ui.agent_sort, "manual");
        assert_eq!(outcome.status.map(|s| s.tone), Some("info".to_string()));

        // The descending-name mode is a valid value too (the TUI can set it even
        // though the web picker does not offer it).
        let outcome = engine
            .apply_wire(WireCommand::SetAgentSort {
                sort: "name_desc".to_string(),
            })
            .expect("apply set-agent-sort (name_desc)");
        assert_eq!(engine.config.ui.agent_sort, "name_desc");
        assert_eq!(outcome.status.map(|s| s.tone), Some("info".to_string()));

        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains("agent_sort = \"name_desc\""),
            "flushed config must carry the sort, got:\n{disk}"
        );

        // An unknown mode is a malformed request, blaming the sort, and leaves the value alone.
        let refused = engine
            .apply_wire(WireCommand::SetAgentSort {
                sort: "bogus".to_string(),
            })
            .expect_err("an unknown mode is refused");
        let reasoned = crate::answer::reason_of(&refused);
        assert_eq!(
            (reasoned.reason, reasoned.field.as_deref()),
            (crate::answer::Reason::Invalid, Some("sort"))
        );
        assert_eq!(engine.config.ui.agent_sort, "name_desc");
    }

    /// A tab title and a favicon are about as small as an indicator gets, so a
    /// write that lands on them is confirmed in words.
    #[test]
    fn saving_the_instance_identity_reaches_the_browser() {
        let (mut engine, _tmp) = test_engine();

        let status = engine
            .apply_wire(WireCommand::SetInstanceIdentity {
                title: Some("Workshop".to_string()),
                favicon: None,
            })
            .expect("apply set-instance-identity")
            .status
            .expect("a status");

        assert_eq!(status.message, "Instance name and favicon updated.");
        assert!(
            !status.quiet_on.web,
            "a favicon is too small an indicator to stand in for the confirmation"
        );
    }

    /// A preference the user is looking straight at answers its caller and
    /// raises nothing. The arm that takes something OFF the screen keeps its
    /// sentence, because that sentence is where the way back is named.
    #[test]
    fn a_visibly_confirmed_preference_answers_without_raising_anything() {
        let (mut engine, _tmp) = test_engine();

        let quiet_of = |engine: &mut Engine, cmd: WireCommand| -> (bool, String) {
            let status = engine
                .apply_wire(cmd)
                .expect("apply")
                .status
                .expect("the answer is kept for the caller");
            assert_eq!(status.tone, "info");
            (status.quiet_on.web, status.message)
        };

        // Sort: the whole left pane reorganises under the cursor. Its no-op arm
        // speaks instead, and has a test of its own below.
        assert!(
            quiet_of(
                &mut engine,
                WireCommand::SetAgentSort {
                    sort: "manual".to_string(),
                },
            )
            .0
        );

        // The asymmetric flips. Showing is silent; hiding names the way back.
        engine.config.ui.show_changes_pane = false;
        assert!(
            quiet_of(
                &mut engine,
                WireCommand::SetChangesPaneVisible { visible: true },
            )
            .0
        );
        let (quiet, message) = quiet_of(
            &mut engine,
            WireCommand::SetChangesPaneVisible { visible: false },
        );
        assert!(!quiet, "the hide is the only place the reopen is named");
        assert!(message.contains("show button in the header"));

        engine.config.ui.copy_on_select = false;
        assert!(quiet_of(&mut engine, WireCommand::ToggleCopyOnSelect {}).0);
        let (quiet, message) = quiet_of(&mut engine, WireCommand::ToggleCopyOnSelect {});
        assert!(!quiet, "turning copy-on-select off shows nothing for it");
        assert!(message.contains("Ctrl-Shift-c"));

        engine.config.ui.always_show_tab_strip = false;
        assert!(quiet_of(&mut engine, WireCommand::ToggleAlwaysShowTabStrip {}).0);
        assert!(
            !quiet_of(&mut engine, WireCommand::ToggleAlwaysShowTabStrip {}).0,
            "turning it off can make the strip vanish"
        );
    }

    /// An action that did nothing because the state already held is confirmed
    /// on both surfaces: with no feedback there, a silent error and a clean
    /// no-op look exactly alike. These are the four settings-shaped ones; the
    /// two agent-shaped ones have tests of their own.
    #[test]
    fn a_settings_no_op_says_so_on_both_surfaces() {
        let (mut engine, _tmp) = test_engine();

        let answer_of = |engine: &mut Engine, cmd: WireCommand| -> (bool, String) {
            let status = engine
                .apply_wire(cmd)
                .expect("apply")
                .status
                .expect("a no-op still answers");
            assert_eq!(status.tone, "info");
            (status.quiet_on.web, status.message)
        };

        // An empty instance-identity body: nothing to do at all.
        let (quiet, message) = answer_of(
            &mut engine,
            WireCommand::SetInstanceIdentity {
                title: None,
                favicon: None,
            },
        );
        assert!(!quiet, "nothing to update must say so");
        assert_eq!(message, "Nothing to update.");

        // The same identity written twice: the second write changes nothing.
        let _ = answer_of(
            &mut engine,
            WireCommand::SetInstanceIdentity {
                title: Some("Workshop".to_string()),
                favicon: None,
            },
        );
        let (quiet, message) = answer_of(
            &mut engine,
            WireCommand::SetInstanceIdentity {
                title: Some("Workshop".to_string()),
                favicon: None,
            },
        );
        assert!(!quiet, "an unchanged identity write must say so");
        assert_eq!(message, "Instance identity unchanged.");

        // The sort the list already uses.
        let _ = answer_of(
            &mut engine,
            WireCommand::SetAgentSort {
                sort: "name".to_string(),
            },
        );
        let (quiet, message) = answer_of(
            &mut engine,
            WireCommand::SetAgentSort {
                sort: "name".to_string(),
            },
        );
        assert!(!quiet, "a sort that is already active must say so");
        assert_eq!(message, "Agent sort is already \"name\".");
    }

    /// Detaching an agent that is not running did nothing because the state
    /// already held, so it says so rather than leaving an unchanged row to be
    /// read as a silent failure.
    #[test]
    fn apply_wire_detach_session_not_running_says_so() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feat");
        engine.sessions.push(session);

        let status = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply detach")
            .status
            .expect("a status");

        assert!(
            status.message.contains("is not running"),
            "msg: {}",
            status.message
        );
        assert!(
            !status.quiet_on.web,
            "a detach that stopped nothing must say so: {}",
            status.message
        );
    }

    /// One band of chrome is a small indicator, and on an agent with no pull
    /// request attached nothing moves at all, so the move is confirmed.
    #[test]
    fn moving_the_pr_banner_reaches_the_browser() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.pr_banner_position = "top".to_string();

        let status = engine
            .apply_wire(WireCommand::TogglePrBannerPosition {})
            .expect("apply toggle")
            .status
            .expect("a status");

        assert_eq!(
            status.message,
            "PR banner moved to the bottom of the agent pane."
        );
        assert!(
            !status.quiet_on.web,
            "with no pull request attached, nothing moves and only this says so"
        );
    }

    #[test]
    fn apply_wire_toggle_pr_banner_position_swaps_top_and_bottom() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.pr_banner_position = "top".to_string();

        engine
            .apply_wire(WireCommand::TogglePrBannerPosition {})
            .expect("apply toggle");
        assert_eq!(engine.config.ui.pr_banner_position, "bottom");

        engine
            .apply_wire(WireCommand::TogglePrBannerPosition {})
            .expect("apply toggle back");
        assert_eq!(engine.config.ui.pr_banner_position, "top");

        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains("pr_banner_position = \"top\""),
            "flushed config must carry the position, got:\n{disk}"
        );
    }

    /// The lifecycle rule, counted rather than merely observed: an off-to-on
    /// site launches the probe and does NOTHING else, and the probe's own
    /// completion arms pull-request work exactly once.
    ///
    /// Counting is the point. Acting on the PRE-probe status meant an enable
    /// launched a refresh from a stale answer, and the completion then launched
    /// a second refresh AND another poller. `spawn_pr_sync_worker` had no
    /// single-instance guard and the running poller reads its kill switch only
    /// once every few seconds, so a fast off-then-on left the old poller alive
    /// and created a permanent second one. A test that only asserted "a poller
    /// exists" would have passed with three of them.
    #[test]
    fn a_rapid_off_on_off_on_arms_one_poller_and_one_refresh_per_enable() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program =
            crate::gh::probe_test_support::stand_in_gh_serving(dir.path(), &["github.com"]).into();
        engine.github_integration_enabled = false;
        engine.config.ui.github_integration = false;

        let counts = |engine: &Engine| {
            (
                engine.pr_sync.refresh_starts(),
                engine.pr_sync.poller_starts(),
            )
        };
        let toggle = |engine: &mut Engine| {
            engine
                .apply_wire(WireCommand::ToggleGithubIntegration {})
                .expect("toggle github integration");
        };

        toggle(&mut engine);
        let after_first_enable = counts(&engine);
        settle_gh_probe(&mut engine);
        let after_first_probe = counts(&engine);
        assert_eq!(engine.gh_status, crate::model::GhStatus::Available);

        toggle(&mut engine);
        assert!(!engine.pr_sync.is_armed(), "disabling disarms immediately");

        // Straight back on, inside the poller's read window.
        toggle(&mut engine);
        let after_second_enable = counts(&engine);
        settle_gh_probe(&mut engine);
        let after_second_probe = counts(&engine);

        assert_eq!(
            (
                after_first_enable,
                after_first_probe,
                after_second_enable,
                after_second_probe,
            ),
            ((0, 0), (1, 1), (1, 1), (2, 1)),
            "(refreshes, pollers) after: first enable, its probe, second enable, its probe. \
             An enable must arm nothing on its own, each probe must arm exactly one refresh, \
             and there must never be a second poller.",
        );
    }

    /// A success followed by a decisive failure must leave ZERO pollers armed.
    /// The handler must change the arm flag with the status, or work armed from
    /// the older, better answer would go on polling `gh` while the interface
    /// said GitHub was unavailable.
    #[test]
    fn a_success_followed_by_a_decisive_failure_leaves_zero_pollers_armed() {
        for outcome in [
            crate::gh::GhProbe::Decided {
                available: false,
                policy: crate::gh::GithubHostPolicy::Hosts(std::collections::BTreeSet::default()),
                protocols: BTreeMap::default(),
            },
            crate::gh::GhProbe::NotInstalled,
        ] {
            let (mut engine, _tmp) = test_engine();
            engine.github_integration_enabled = true;
            engine.process_worker_event(crate::worker::WorkerEvent::GhStatusChecked {
                generation: engine.gh_probe.generation,
                outcome: crate::gh::GhProbe::Decided {
                    available: true,
                    policy: crate::gh::GithubHostPolicy::Hosts(
                        ["github.com".to_string()].into_iter().collect(),
                    ),
                    protocols: BTreeMap::default(),
                },
            });
            assert!(engine.pr_sync.is_armed(), "a success arms the work");
            assert_eq!(engine.pr_sync.poller_starts(), 1);

            engine.process_worker_event(crate::worker::WorkerEvent::GhStatusChecked {
                generation: engine.gh_probe.generation,
                outcome: outcome.clone(),
            });

            assert!(
                !engine.pr_sync.is_armed(),
                "a decisive {outcome:?} must disarm pull-request work",
            );
            assert_eq!(
                engine.pr_sync.poller_starts(),
                1,
                "and must not have started another poller on the way",
            );
        }
    }

    /// The mirror image: a TRANSIENT result decides nothing, so it must leave
    /// the armed work alone rather than tearing it down.
    #[test]
    fn a_transient_failure_after_a_success_leaves_the_work_armed() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.process_worker_event(crate::worker::WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Decided {
                available: true,
                policy: crate::gh::GithubHostPolicy::Hosts(
                    ["github.com".to_string()].into_iter().collect(),
                ),
                protocols: BTreeMap::default(),
            },
        });
        assert!(engine.pr_sync.is_armed());

        engine.process_worker_event(crate::worker::WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Transient("timed out".to_string()),
        });

        assert!(
            engine.pr_sync.is_armed(),
            "a transient failure decides nothing and must not disarm",
        );
        assert_eq!(engine.pr_sync.poller_starts(), 1);
    }

    #[test]
    fn the_web_toggle_re_runs_the_host_probe_on_every_off_to_on_transition() {
        // A user who logs in to their enterprise host after starting the server
        // and then enables the integration must get a fresh answer from `gh`,
        // not the empty set the server booted with.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program =
            crate::gh::probe_test_support::stand_in_gh(dir.path(), "exit 0").into();
        engine.github_integration_enabled = false;
        engine.config.ui.github_integration = false;
        assert_eq!(engine.gh_probe.generation, 0);

        engine
            .apply_wire(WireCommand::ToggleGithubIntegration {})
            .expect("toggle on");
        assert_eq!(engine.gh_probe.generation, 1, "enabling re-runs the probe");

        engine
            .apply_wire(WireCommand::ToggleGithubIntegration {})
            .expect("toggle off");
        assert_eq!(
            engine.gh_probe.generation, 1,
            "disabling asks gh nothing new",
        );

        engine
            .apply_wire(WireCommand::ToggleGithubIntegration {})
            .expect("toggle on again");
        assert_eq!(
            engine.gh_probe.generation, 2,
            "off and on again re-runs the probe a second time",
        );
    }

    /// The web app menu's "Re-check GitHub". It writes no config and it works
    /// while `gh` is broken, which is the only state it is for.
    #[test]
    fn apply_wire_recheck_github_asks_gh_again_and_recovers() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program =
            crate::gh::probe_test_support::stand_in_gh_serving(dir.path(), &["github.com"]).into();
        engine.github_integration_enabled = true;
        engine.config.ui.github_integration = true;
        engine.gh_status = crate::model::GhStatus::Unreachable;

        let outcome = engine
            .apply_wire(WireCommand::RecheckGithub {})
            .expect("apply re-check");
        assert!(
            outcome.status.is_some(),
            "the press is answered immediately, not silently",
        );
        assert_eq!(engine.gh_probe.generation, 1, "the probe was spawned");

        settle_gh_probe(&mut engine);
        assert_eq!(engine.gh_status, crate::model::GhStatus::Available);
        assert!(
            engine.config.ui.github_integration,
            "and nothing about the config was touched",
        );
    }

    #[test]
    fn apply_wire_toggle_github_integration_flips_flag() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        // Enabling re-runs the host probe; point it at a stand-in serving one
        // host so the suite never shells out to the real `gh`.
        engine.gh_probe.program =
            crate::gh::probe_test_support::stand_in_gh_serving(dir.path(), &["github.com"]).into();
        engine.github_integration_enabled = false;
        engine.config.ui.github_integration = false;

        engine
            .apply_wire(WireCommand::ToggleGithubIntegration {})
            .expect("apply toggle");
        assert!(engine.github_integration_enabled, "runtime flag flips on");
        assert!(
            engine.config.ui.github_integration,
            "config flag flips on in lockstep with the runtime flag"
        );
        assert!(
            !engine.pr_sync.is_armed(),
            "the enable itself arms nothing: the probe it launched decides",
        );
        settle_gh_probe(&mut engine);
        assert!(
            engine.pr_sync.is_armed(),
            "the probe answering that a host works is what arms PR sync",
        );

        engine
            .apply_wire(WireCommand::ToggleGithubIntegration {})
            .expect("apply toggle back");
        assert!(!engine.github_integration_enabled);
        assert!(!engine.config.ui.github_integration);
        assert!(
            !engine.pr_sync.is_armed(),
            "disabling must disarm PR sync and clear cached PR statuses"
        );
        assert!(engine.agent_prs.is_empty());
    }

    #[test]
    fn apply_wire_toggle_always_show_tab_strip_flips_and_persists() {
        let (mut engine, _tmp) = test_engine();
        let start = engine.config.ui.always_show_tab_strip;

        engine
            .apply_wire(WireCommand::ToggleAlwaysShowTabStrip {})
            .expect("apply toggle");
        assert_eq!(
            engine.config.ui.always_show_tab_strip, !start,
            "in-memory value must flip immediately"
        );

        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains(&format!("always_show_tab_strip = {}", !start)),
            "flushed config must carry the flipped value, got:\n{disk}"
        );

        engine
            .apply_wire(WireCommand::ToggleAlwaysShowTabStrip {})
            .expect("apply toggle back");
        assert_eq!(engine.config.ui.always_show_tab_strip, start);
    }

    #[test]
    fn apply_wire_toggle_tab_reaches_agent_flips_and_persists() {
        let (mut engine, _tmp) = test_engine();
        let start = engine.config.ui.tab_reaches_agent;

        engine
            .apply_wire(WireCommand::ToggleTabReachesAgent {})
            .expect("apply toggle");
        assert_eq!(
            engine.config.ui.tab_reaches_agent, !start,
            "in-memory value must flip immediately"
        );

        engine.config_writer.flush();
        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains(&format!("tab_reaches_agent = {}", !start)),
            "flushed config must carry the flipped value, got:\n{disk}"
        );

        engine
            .apply_wire(WireCommand::ToggleTabReachesAgent {})
            .expect("apply toggle back");
        assert_eq!(engine.config.ui.tab_reaches_agent, start);
    }

    #[test]
    fn wire_kill_session_pty_deserializes() {
        let json = r#"{"command":"kill_session_pty","args":{"session_id":"s1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::KillSessionPty {
                session_id: "s1".to_string()
            }
        );
    }

    #[test]
    fn apply_wire_kill_session_pty_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::KillSessionPty {
                session_id: "ghost".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    /// The status names BOTH tabs the close moved: the one that went, the way
    /// the strip labelled it before the close, and the one that took its place,
    /// the way the strip labels it after.
    /// A toast that named only the successor left the user guessing which pill
    /// had just disappeared, and one built from the row provider could
    /// contradict the confirmation that raised it.
    #[test]
    fn apply_wire_close_slot_tab_names_the_closed_tab_and_its_successor() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "t2".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("t2"), tab);

        let outcome = engine
            .apply_wire(WireCommand::CloseAgentTab {
                session_id: "s1".to_string(),
                tab_id: "s1-slot".to_string(),
                force: false,
            })
            .expect("apply close");

        assert_eq!(outcome.promoted.as_deref(), Some("t2"));
        let status = outcome.status.expect("a status");
        assert_eq!(
            status.message,
            "Closed the first tab, Claude. Codex took its place as the agent's first tab."
        );
        assert!(
            !status.quiet_on.web,
            "closing a tab is destructive, and the slot handover is invisible"
        );
    }

    /// An extra tab's close names the tab that went, and says nothing about a
    /// successor, because the slot did not move.
    #[test]
    fn apply_wire_close_extra_tab_names_only_the_closed_tab() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "t2".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("t2"), tab);

        let outcome = engine
            .apply_wire(WireCommand::CloseAgentTab {
                session_id: "s1".to_string(),
                tab_id: "t2".to_string(),
                force: false,
            })
            .expect("apply close");

        assert!(outcome.promoted.is_none());
        let status = outcome.status.expect("a status");
        assert_eq!(status.message, "Closed the Codex tab.");
        assert!(
            !status.quiet_on.web,
            "closing a tab is destructive, so the browser is told in words"
        );
    }

    /// Making a tab first is confirmed naming the tab and the agent as chips,
    /// and asking again for the tab that is first now says nothing changed.
    #[test]
    fn apply_wire_make_agent_tab_first_says_which_tab_took_the_pin() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "t2".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("t2"), tab);
        let make_first = || WireCommand::MakeAgentTabFirst {
            session_id: "s1".to_string(),
            tab_id: "t2".to_string(),
        };

        let moved = engine.apply_wire(make_first()).expect("move the pin");
        let again = engine.apply_wire(make_first()).expect("ask again");

        let moved = moved.status.expect("a confirmation");
        assert_eq!(
            moved.message,
            "The Codex tab is the first tab of s1-title now, so it is the one that starts and \
             resumes the agent."
        );
        let names: Vec<_> = moved
            .segments
            .iter()
            .flatten()
            .filter_map(|segment| match segment {
                ProseSegment::Name { name, .. } => Some(name.as_str()),
                ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, vec!["Codex", "s1-title"]);
        assert!(!moved.quiet_on.web, "a moved pin is too small to see");
        assert_eq!(
            again.status.expect("a confirmation").message,
            "The Codex tab already is the first tab of s1-title, so nothing changed."
        );
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t2");
    }

    /// Stopping a tab ends its process and keeps the tab: the agent detaches
    /// only when no other tab of it is running, a tab that is not running says
    /// so, and a tab of another agent is unknown here.
    #[test]
    fn apply_wire_stop_agent_tab_ends_the_process_and_keeps_the_tab() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        for id in ["s1", "s2"] {
            let mut session = sample_session(id, "p1", id);
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = worktree.path().to_string_lossy().to_string();
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        let tab = crate::model::AgentTab {
            id: "t2".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("t2"), tab);
        for tab in ["s1-slot", "t2"] {
            let client = crate::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                worktree.path(),
                24,
                80,
                engine.config.ui.agent_scrollback_lines,
                &[],
            )
            .expect("spawn cat provider");
            engine.providers.insert(TabId::new(tab), client);
        }
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        let stop = |engine: &mut Engine, session: &str, tab: &str| {
            engine.apply_wire(WireCommand::StopAgentTab {
                session_id: session.to_string(),
                tab_id: tab.to_string(),
            })
        };

        let outcome = stop(&mut engine, "s1", "t2").expect("stop the extra tab");
        assert_eq!(outcome.detached, Some(false));
        assert_eq!(
            outcome.status.expect("a status").message,
            "Stopped the Codex tab. Its other tabs are still running."
        );
        assert!(!engine.providers.contains_key(TabIdRef::new("t2")));
        assert!(
            engine.agent_tabs.contains_key(TabIdRef::new("t2")),
            "a stopped tab stays in the strip"
        );

        let again = stop(&mut engine, "s1", "t2").expect("stop it again");
        assert_eq!(
            again.status.expect("a status").message,
            "The Codex tab is not running. It stays stopped, and it does not come back when \
             dux starts again."
        );

        let last = stop(&mut engine, "s1", "s1-slot").expect("stop the last running tab");
        assert_eq!(last.detached, Some(true));
        assert_eq!(
            last.status.expect("a status").message,
            "Stopped the Claude tab. It was the agent's last running tab, so the agent is \
             detached now; start it again from its menu."
        );
        assert_eq!(
            engine.sessions[0].status,
            crate::model::SessionStatus::Detached
        );

        let refused = stop(&mut engine, "s2", "t2").unwrap_err();
        assert!(refused.to_string().contains("unknown tab"), "{refused}");
    }

    #[test]
    fn apply_wire_kill_session_pty_not_running_is_idempotent_noop() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let session = sample_session("s1", "p1", "feat");
        engine.sessions.push(session);

        // No provider in the map → nothing to kill, but it still succeeds.
        let outcome = engine
            .apply_wire(WireCommand::KillSessionPty {
                session_id: "s1".to_string(),
            })
            .expect("apply kill");
        let status = outcome.status.expect("a status");
        assert!(
            !status.quiet_on.web,
            "a kill that killed nothing must say so: {}",
            status.message
        );
        assert!(
            status.message.contains("is not running"),
            "msg: {}",
            status.message
        );
    }

    #[test]
    fn apply_wire_kill_session_pty_kills_and_detaches() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // Spawn a real `cat` PTY so the session counts as running.
        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            worktree.path(),
            24,
            80,
            engine.config.ui.agent_scrollback_lines,
            &[],
        )
        .expect("spawn cat provider");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        engine.mark_session_desired_running("s1", crate::model::DesiredRunning::Running);
        // Seed an auxiliary resume-state map the kill must also clear.
        engine
            .pty_input
            .insert("s1".to_string(), std::time::Instant::now());

        let outcome = engine
            .apply_wire(WireCommand::KillSessionPty {
                session_id: "s1".to_string(),
            })
            .expect("apply kill");
        let status = outcome.status.expect("a status");
        assert!(
            status.message.contains("Closed the last tab"),
            "msg: {}",
            status.message
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "provider must be dropped"
        );
        assert!(
            engine.sessions.iter().any(|s| s.id == "s1"),
            "the session row must survive the kill"
        );
        assert_eq!(
            engine.sessions[0].status,
            crate::model::SessionStatus::Detached,
            "killed agent is detached, not deleted"
        );
        // The auxiliary resume state must be cleared so a later reconnect starts
        // clean, and desired_running cleared so startup auto-reopen won't relaunch
        // the agent the user explicitly killed.
        assert!(!engine.pty_input.contains_key("s1-slot"));
        assert!(
            !engine.sessions[0].desired_running,
            "an explicit kill clears desired_running"
        );
    }

    #[test]
    fn apply_wire_kill_session_pty_clears_in_flight_launch_key() {
        // kill_session_pty must route through `clear_tab_runtime`: a
        // hand-rolled tab-runtime clear
        // (providers/pins/pty_activity/pty_input/resume_fallback) misses the
        // in-flight `AgentLaunch` key, so a KillSessionPty racing an in-flight
        // launch leaves "already launching" reported forever.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            worktree.path(),
            24,
            80,
            engine.config.ui.agent_scrollback_lines,
            &[],
        )
        .expect("spawn cat provider");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new(
            "s1-slot",
        )));

        engine
            .apply_wire(WireCommand::KillSessionPty {
                session_id: "s1".to_string(),
            })
            .expect("apply kill");

        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot"
            ))),
            "kill_session_pty must clear the in-flight AgentLaunch key for the killed tab"
        );
    }

    #[test]
    fn apply_wire_force_reconnect_clears_in_flight_launch_key() {
        // The force branch of `reconnect_session` must clear tab runtime state
        // through `clear_tab_runtime`, which also drops the in-flight
        // `AgentLaunch` key: a ForceReconnect racing a stale in-flight launch
        // for that tab would otherwise leave the key set, and the
        // `DispatchAgentLaunch` chokepoint would refuse the new launch with
        // "already launching".
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        let wt = tmp.path().join("wt-s1");
        std::fs::create_dir_all(&wt).unwrap();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.to_string_lossy().to_string();
        engine.sessions.push(session);
        // Simulate a stale in-flight marker left behind by a prior launch.
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new("s1")));

        let outcome = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: true,
            })
            .expect("apply force reconnect");

        let status = outcome
            .status
            .expect("force reconnect surfaces a busy status");
        assert_eq!(
            status.tone, "busy",
            "the stale in-flight key must be cleared before dispatch so the new \
             launch proceeds instead of being refused as \"already launching\": {}",
            status.message
        );
        assert!(
            status.message.contains("Starting fresh agent \"s1-title\""),
            "msg: {}",
            status.message
        );
    }

    #[test]
    fn apply_wire_detach_agent_stops_every_tab() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // An extra tab with its own row, plus a live provider for BOTH the
        // session-slot tab (keyed by its own tab id) and the extra tab.
        let tab = crate::model::AgentTab {
            id: "tab-2".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let spawn = |name: &str| {
            crate::pty::PtyClient::spawn_with_env(
                name,
                &[],
                worktree.path(),
                24,
                80,
                engine.config.ui.agent_scrollback_lines,
                &[],
            )
            .expect("spawn provider")
        };
        engine.providers.insert(TabId::new("s1-slot"), spawn("cat"));
        engine.providers.insert(TabId::new("tab-2"), spawn("cat"));
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        engine.mark_session_desired_running("s1", crate::model::DesiredRunning::Running);

        let outcome = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply detach");
        let status = outcome.status.expect("a status");
        // A spinner, not a success: the children were ASKED to go, and whether
        // they went on their own or had to be forced is not known yet.
        assert_eq!(status.tone, "busy", "msg: {}", status.message);
        assert_eq!(status.key.as_deref(), Some("detach-agent:s1"));
        assert_eq!(status.message, "Asking \"s1-title\" to shut down…");
        // The busy toast chips the agent's name like its final does.
        assert_eq!(
            serde_json::to_value(status.segments.as_ref().expect("built from parts")).unwrap(),
            serde_json::json!([
                "Asking ",
                {"name": "s1-title", "quoted": true},
                " to shut down…"
            ])
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "session-slot tab stopped"
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("tab-2")),
            "extra tab stopped"
        );
        assert_eq!(
            engine.sessions[0].status,
            crate::model::SessionStatus::Detached
        );
        assert!(
            engine.agent_tabs.contains_key(TabIdRef::new("tab-2")),
            "detach keeps tab rows (reopenable)"
        );
        assert!(
            !engine.sessions[0].desired_running,
            "detach clears desired_running"
        );
    }

    /// The panic button stays the fast escape hatch. Its arm waits for nothing:
    /// the processes are gone when it returns, so it answers with a final rather
    /// than a spinner, and nothing lands in the terminating set to be waited on.
    #[test]
    fn apply_wire_forced_detach_stops_at_once_and_answers_with_a_final() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.providers.insert(
            TabId::new("s1-slot"),
            crate::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                worktree.path(),
                24,
                80,
                engine.config.ui.agent_scrollback_lines,
                &[],
            )
            .expect("spawn provider"),
        );
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);

        let status = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: true,
            })
            .expect("apply forced detach")
            .status
            .expect("a status");

        assert_eq!(status.tone, "info", "msg: {}", status.message);
        assert!(
            status.message.contains("immediately"),
            "the forced arm says it did not wait: {}",
            status.message
        );
        assert!(engine.providers.is_empty());
        assert!(
            engine.terminating_ptys.is_empty(),
            "nothing was left for the reaper to wait on"
        );
        assert!(engine.pending_detachments.is_empty());
        assert_eq!(
            engine.sessions[0].status,
            crate::model::SessionStatus::Detached
        );
    }

    /// A forced stop over a polite detach already in flight overtakes it and
    /// takes its spinner down, keyed to it. Otherwise the panic button leaves a
    /// spinner promising a wait that is already over.
    #[test]
    fn a_forced_detach_overtakes_a_polite_one_and_replaces_its_spinner() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.providers.insert(
            TabId::new("s1-slot"),
            crate::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                worktree.path(),
                24,
                80,
                engine.config.ui.agent_scrollback_lines,
                &[],
            )
            .expect("spawn provider"),
        );
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);

        let busy = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply detach")
            .status
            .expect("a status");
        assert_eq!(busy.tone, "busy");
        assert_eq!(engine.terminating_ptys.len(), 1);

        let forced = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: true,
            })
            .expect("apply forced detach")
            .status
            .expect("a status");

        assert_eq!(forced.tone, "info");
        assert_eq!(
            forced.key, busy.key,
            "the forced final must retire the spinner the polite detach raised"
        );
        // The overtaken PTY was killed on the spot and is left for the reaper,
        // due now: the reaper is the one place a terminating PTY leaves.
        assert!(
            engine
                .terminating_ptys
                .iter()
                .all(|entry| entry.deadline <= std::time::Instant::now())
        );
        assert!(engine.pending_detachments.is_empty());
        // No second outcome is owed: the barrier went with the spinner.
        assert!(
            engine.reap_terminating_ptys().finals.is_empty(),
            "an overtaken detach must not also emit its own final"
        );
        assert!(engine.terminating_ptys.is_empty(), "one reap takes it");
    }

    /// The whole round trip, spinner AND answer. Every other test here stops at
    /// the busy, which is the half that cannot strand a user: a keyed busy with
    /// no final behind it sits on screen until the timeout guesses at it, so the
    /// final is the half worth pinning.
    #[test]
    fn a_detach_answers_its_own_spinner_with_a_final_on_the_same_key() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.providers.insert(
            TabId::new("s1-slot"),
            crate::pty::PtyClient::spawn_with_env(
                "cat",
                &[],
                worktree.path(),
                24,
                80,
                engine.config.ui.agent_scrollback_lines,
                &[],
            )
            .expect("spawn provider"),
        );
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);

        let busy = engine
            .apply_wire(WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply detach")
            .status
            .expect("a status");
        assert_eq!(busy.tone, "busy");
        let key = busy.key.clone().expect("a keyed busy");

        // The reaper's answer, turned into the wire statuses a browser is fed,
        // through the same call the engine actor makes.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let statuses = loop {
            let finals = engine.reap_terminating_ptys().finals;
            if let Some(outcome) = finals.into_iter().next() {
                break crate::wire::wire_statuses_from_reaction(&outcome.into_reaction());
            }
            assert!(std::time::Instant::now() < deadline, "no final arrived");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };

        assert_eq!(statuses.len(), 1);
        assert_eq!(
            statuses[0].key.as_deref(),
            Some(key.as_str()),
            "the answer has to carry the spinner's key or it retires nothing"
        );
        assert_eq!(statuses[0].tone, "info");
        assert_eq!(
            statuses[0].message,
            "Agent \"s1-title\" shut down and is now detached. Resume it from its \
             row when you need it again."
        );
    }

    /// `force` is optional on the wire, and its absence is the polite path. An
    /// older client that never learned the flag must not get the panic button.
    #[test]
    fn wire_detach_agent_defaults_to_the_polite_path() {
        let json = r#"{"command":"detach_agent","args":{"session_id":"s1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::DetachAgent {
                session_id: "s1".to_string(),
                force: false,
            }
        );
    }

    #[test]
    fn wire_checkout_project_default_branch_deserializes() {
        let json = r#"{"command":"checkout_project_default_branch","args":{"project_id":"p1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            }
        );
    }

    // Initialize a repo on `default_branch` with one commit, then create and
    // check out `feature` so HEAD sits off the default. Returns the temp dir.
    fn init_repo_on_feature_branch(default_branch: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let run = |args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q", "-b", default_branch]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        run(&["commit", "--allow-empty", "-q", "-m", "init"]);
        run(&["switch", "-q", "-c", "feature"]);
        dir
    }

    fn current_git_branch(repo: &std::path::Path) -> String {
        let out = crate::git::test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "symbolic-ref",
                "--short",
                "HEAD",
            ])
            .output()
            .expect("spawn git");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    // Drive the checkout-default-branch worker chain the same way the web engine
    // actor's drain does (engine_actor.rs): pull the inspection event (worker 1)
    // off `worker_rx`, run `process_worker_event`, then feed the reaction through
    // BOTH `wire_statuses_from_reaction` (the Status outcomes) and
    // `drive_checkout_followup` (the Known case, which spawns worker 2). Returns
    // every status the actor would broadcast across both phases, in order.
    fn drive_checkout_chain(engine: &mut Engine) -> Vec<WireStatus> {
        let mut statuses = Vec::new();
        // Phase 1: the inspection worker. The Known case spawns worker 2; the
        // other cases produce their final status here.
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("inspection worker event");
        let reaction = engine.process_worker_event(event);
        statuses.extend(wire_statuses_from_reaction(&reaction));
        let spawned_switch = matches!(
            reaction,
            EventReaction::DispatchProjectDefaultBranchCheckout { .. }
        );
        statuses.extend(engine.drive_checkout_followup(&reaction));
        if spawned_switch {
            // Phase 2: the switch worker's completion carries the success/failure
            // status, surfaced by the actor's wire_statuses_from_reaction drain.
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("switch worker event");
            let reaction = engine.process_worker_event(event);
            statuses.extend(wire_statuses_from_reaction(&reaction));
        }
        statuses
    }

    /// Whatever the chain ended in, the repository is free again: the next
    /// request for it is not refused as a duplicate.
    fn assert_checkout_accepted_again(engine: &Engine, project_id: &str) {
        let path = engine
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .expect("the project")
            .path
            .clone();
        assert_eq!(
            engine.project_folder_action(&path),
            None,
            "the checkout's ending must release the repository"
        );
    }

    /// A second request for the same repository while one runs is refused with
    /// an ordinary warning (not an error, not sticky) and starts nothing.
    #[test]
    fn apply_wire_checkout_project_default_branch_refuses_a_second_request_while_one_runs() {
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("trunk".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        engine.projects.push(project);

        let first = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("first checkout");
        assert_eq!(first.status.expect("busy").tone, "busy");
        assert_eq!(engine.pending_web_checkout_ops.len(), 1);

        let second = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("a repeat is refused with a status, not an error");
        let status = second.status.expect("the refusal");
        assert_eq!(status.tone, "warning");
        assert!(
            !status.sticky,
            "a refusal needs no action outside the toast"
        );
        assert_eq!(
            status.message,
            "dux is already checking out the default branch for project \"p1-name\". Wait for \
             it to finish; its result will say where the project's worktrees branch from."
        );
        assert_eq!(
            serde_json::to_value(status.segments.as_ref().expect("built from parts")).unwrap(),
            serde_json::json!([
                "dux is already checking out the default branch for project ",
                {"name": "p1-name", "quoted": true},
                ". Wait for it to finish; its result will say where the project's worktrees \
                 branch from."
            ]),
            "the refusal carries the project as a part, so the toast chips it"
        );
        assert_eq!(
            engine.pending_web_checkout_ops.len(),
            1,
            "the refusal must not start a second chain"
        );

        let statuses = drive_checkout_chain(&mut engine);
        assert_eq!(statuses.last().expect("final").tone, "info");
        assert_checkout_accepted_again(&engine, "p1");
    }

    /// The event a panicking switch worker is turned into (see
    /// `run_checkout_job_reporting_panics`) is a failed completion, and that
    /// failure must release the repository like any other ending, so the next
    /// request is accepted rather than refused as a duplicate forever.
    #[test]
    fn a_failed_switch_completion_releases_the_repository_for_the_next_request() {
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("trunk".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        engine.projects.push(project.clone());

        engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("first checkout");
        let op_id = engine
            .pending_web_checkout_ops
            .keys()
            .next()
            .cloned()
            .expect("the web op");
        assert_eq!(
            engine.project_folder_action(&project.path),
            Some(crate::engine::ProjectFolderAction::CheckoutDefaultBranch)
        );

        engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
            action: NonDefaultBranchAction::CheckoutProjectDefault { project },
            target_branch: "trunk".to_string(),
            result: Err("Worker panicked: the switch blew up".to_string()),
            status_op_id: Some(op_id),
        });

        assert_checkout_accepted_again(&engine, "p1");
        let again = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("second checkout");
        assert_eq!(
            again.status.expect("busy").tone,
            "busy",
            "the second request starts a chain of its own"
        );
    }

    /// A browser's checkout whose new base SQLite will not save resolves its op
    /// with the sticky save error, keyed to the op's busy, and the base stays
    /// what it was: the same ending the terminal UI gets.
    #[test]
    fn a_web_checkout_whose_base_cannot_be_saved_resolves_with_the_sticky_error() {
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        // No SQLite row, so the save matches nothing and fails.
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        engine.projects.push(project.clone());

        let busy = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout")
            .status
            .expect("busy");
        let op_id = engine
            .pending_web_checkout_ops
            .keys()
            .next()
            .cloned()
            .expect("the web op");

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "trunk".to_string(),
                result: Ok(()),
                status_op_id: Some(op_id),
            });

        let statuses = wire_statuses_from_reaction(&reaction);
        assert_eq!(statuses.len(), 1, "one final, and it is the error");
        let status = &statuses[0];
        assert_eq!(status.tone, "error");
        assert!(status.sticky);
        assert_eq!(status.key, busy.key, "the final replaces the busy");
        assert!(
            status.message.starts_with(
                "The folder of project \"p1-name\" is on \"trunk\", but new worktrees still \
                 branch from \"feature\" because dux could not save the new base ("
            ),
            "{}",
            status.message
        );
        let segments =
            serde_json::to_value(status.segments.as_ref().expect("built from parts")).unwrap();
        for name in ["p1-name", "trunk", "feature"] {
            assert!(
                segments
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!({"name": name, "quoted": true})),
                "{name} must be a part: {segments}"
            );
        }
        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
        assert!(engine.pending_web_checkout_ops.is_empty());
        assert_checkout_accepted_again(&engine, "p1");
    }

    /// A failed inspection ends the chain with a toast that times out, so the
    /// log is the only lasting record of why, the same as a failed switch.
    #[test]
    fn a_failed_default_branch_inspection_is_logged() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/srv/repo-inspect");
        engine.projects.push(project.clone());

        let (_, lines) = crate::logger::capture_for_test(|| {
            engine.process_worker_event(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project,
                result: Err("fatal: not a git repository".to_string()),
                status_op_id: None,
            })
        });

        assert!(
            lines.iter().any(|line| line.starts_with("ERROR")
                && line.contains("/srv/repo-inspect")
                && line.contains("fatal: not a git repository")),
            "{lines:?}"
        );
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_switches_from_feature() {
        // A project whose persisted leading branch ("trunk") differs from HEAD
        // ("feature") gets switched back, and the in-memory state updates to
        // Leading, mirroring the TUI's Known-default-branch outcome. apply_wire
        // now returns Busy and spawns the inspection worker; the switch happens
        // off-thread, driven through the two-worker chain like the web actor.
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("trunk".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout");
        let busy = outcome.status.expect("busy status");
        assert_eq!(busy.tone, "busy");
        assert!(
            busy.message
                .contains("Checking the default branch for project \"p1-name\""),
            "unexpected busy message: {}",
            busy.message
        );

        let statuses = drive_checkout_chain(&mut engine);
        assert_checkout_accepted_again(&engine, "p1");
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "info");
        assert!(
            status
                .message
                .contains("Checked out \"trunk\" for project \"p1-name\""),
            "unexpected message: {}",
            status.message
        );
        // HEAD actually moved in the temp repo.
        assert_eq!(current_git_branch(repo.path()), "trunk");
        let updated = &engine.projects[0];
        assert_eq!(updated.current_branch, "trunk");
        assert_eq!(updated.branch_status, ProjectBranchStatus::Leading);
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_switch_failure_reports_error() {
        // Worker 2 fails: the persisted leading branch ("ghost") does not exist,
        // so `git switch` errors. The inspection (which trusts the persisted
        // leading branch) yields Known, worker 2 runs the switch and fails, and
        // the completion arm surfaces the TUI's exact failure wording. HEAD stays
        // on feature.
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("ghost".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::NotLeading;
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout");
        assert_eq!(outcome.status.expect("busy status").tone, "busy");

        let statuses = drive_checkout_chain(&mut engine);
        assert_checkout_accepted_again(&engine, "p1");
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "error");
        assert!(
            status.message.contains("Couldn't check out \"ghost\" in")
                && status
                    .message
                    .contains("Resolve in your terminal and retry"),
            "unexpected message: {}",
            status.message
        );
        // The failed switch leaves HEAD where it was.
        assert_eq!(current_git_branch(repo.path()), "feature");
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_inspection_error_reports_error() {
        // Worker 1 fails: the project's path points at a directory that is not a
        // git repo, so `git::current_branch` errors. (The `path_missing` guard is
        // a stored flag, not a live filesystem check, so a non-repo path with
        // `path_missing == false` reaches the inspection worker.) The inspection
        // arm surfaces the "Couldn't inspect the default branch" wording and no
        // switch is spawned.
        let not_a_repo = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", not_a_repo.path().to_string_lossy().as_ref());
        project.leading_branch = None;
        project.current_branch = "feature".to_string();
        project.path_missing = false;
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout");
        assert_eq!(outcome.status.expect("busy status").tone, "busy");

        let statuses = drive_checkout_chain(&mut engine);
        assert_checkout_accepted_again(&engine, "p1");
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "error");
        assert!(
            status
                .message
                .contains("Couldn't inspect the default branch for project \"p1-name\""),
            "unexpected message: {}",
            status.message
        );
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_already_on_leading_is_noop() {
        // HEAD already equals the persisted leading branch: no switch, an info
        // status, and the branch is left untouched (the TUI's None outcome).
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        // Pin the leading branch to the branch HEAD is on so it is already leading.
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout");
        assert_eq!(outcome.status.expect("busy status").tone, "busy");

        let statuses = drive_checkout_chain(&mut engine);
        assert_checkout_accepted_again(&engine, "p1");
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "info");
        assert!(
            status
                .message
                .contains("already on the leading branch \"feature\""),
            "unexpected message: {}",
            status.message
        );
        assert_eq!(current_git_branch(repo.path()), "feature");
        assert_eq!(
            engine.projects[0].branch_status,
            ProjectBranchStatus::Leading
        );
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_heuristic_errors() {
        // No origin/HEAD and HEAD is neither main nor master, so the default
        // branch can't be determined: the TUI refuses with an error status
        // rather than guessing. No leading_branch is persisted here so the
        // heuristic path runs.
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = None;
        project.current_branch = "feature".to_string();
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .expect("checkout");
        assert_eq!(outcome.status.expect("busy status").tone, "busy");

        let statuses = drive_checkout_chain(&mut engine);
        assert_checkout_accepted_again(&engine, "p1");
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "error");
        assert!(
            status
                .message
                .contains("Can't determine the default branch"),
            "unexpected message: {}",
            status.message
        );
        // Heuristic refusal leaves HEAD where it was.
        assert_eq!(current_git_branch(repo.path()), "feature");
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_unknown_project_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "ghost".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown project"), "err: {err}");
    }

    #[test]
    fn apply_wire_checkout_project_default_branch_path_missing_errors() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/repo");
        project.path_missing = true;
        engine.projects.push(project);
        let err = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("Cannot check out default branch: path not found for \"p1-name\""),
            "err: {err}"
        );
        assert_eq!(chip_names(&err), ["p1-name"], "the project is a chip");
    }

    #[test]
    fn checkout_default_branch_busy_is_keyed() {
        // `sample_project` has path_missing=false, so the busy is returned
        // synchronously (the inspection worker is spawned in the background and
        // its result is irrelevant to this test).
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let outcome = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".into(),
            })
            .expect("apply");
        let s = outcome.status.expect("busy status");
        assert_eq!(s.tone, "busy");
        // The busy now carries the checkout op's opaque correlation id (not a
        // hand-authored key); its final shares the same id so it replaces this
        // spinner. The op is registered until the worker chain resolves it.
        let key = s.key.as_deref().expect("checkout busy must be keyed");
        assert!(
            key.starts_with("op-"),
            "checkout busy must carry the StatusOp's opaque id, got {key:?}"
        );
        assert!(
            engine.pending_web_checkout_ops.contains_key(key),
            "the checkout op must be registered under its busy key"
        );

        // The checkout holds the project folder: a pull of the same project,
        // which would switch the folder back to its base, and a change of its
        // base are refused and told which operation they are waiting for.
        for command in [
            WireCommand::PullProject {
                project_id: "p1".into(),
            },
            WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".into(),
                branch: "develop".into(),
            },
        ] {
            let refused = engine
                .apply_wire(command.clone())
                .expect("a refusal is a status, not an error");
            let refusal = refused.status.expect("the refusal");
            assert_eq!(refusal.tone, "warning", "{command:?}");
            assert_eq!(
                refusal.message,
                "dux is already checking out the default branch for project \"p1-name\". Wait \
                 for it to finish; its result will say where the project's worktrees branch from.",
                "{command:?}"
            );
        }
        assert!(engine.pending_change_base_ops.is_empty());
    }

    #[test]
    fn wire_change_project_base_branch_deserializes() {
        let json = r#"{"command":"change_project_base_branch","args":{"project_id":"p1","branch":"develop"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".to_string(),
                branch: "develop".to_string(),
            }
        );
    }

    /// A project on `feature` in a repository whose other branch is `trunk`,
    /// stored in SQLite the way an add leaves it.
    fn change_base_fixture() -> (tempfile::TempDir, Engine, crate::test_scratch::ScratchDir) {
        let (repo, engine, tmp) = unstored_change_base_fixture();
        let project = &engine.projects[0];
        engine
            .session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: project.id.clone(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: None,
                leading_branch: Some("feature".to_string()),
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .expect("seed the project row");
        (repo, engine, tmp)
    }

    /// [`change_base_fixture`]'s project, with no SQLite row.
    fn unstored_change_base_fixture() -> (tempfile::TempDir, Engine, crate::test_scratch::ScratchDir)
    {
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, tmp) = test_engine();
        let mut project = sample_project("p1", repo.path().to_string_lossy().as_ref());
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        project.branch_status = ProjectBranchStatus::Leading;
        engine.projects.push(project);
        (repo, engine, tmp)
    }

    /// Wait for the change worker and hand its answer to the engine, the way
    /// either surface's drain does; returns the statuses it produced.
    fn drive_change_base(engine: &mut Engine) -> Vec<WireStatus> {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the change worker answers");
            let done = matches!(event, WorkerEvent::ProjectBaseBranchChanged { .. });
            let reaction = engine.process_worker_event(event);
            if done {
                return wire_statuses_from_reaction(&reaction);
            }
        }
    }

    fn change_base(engine: &mut Engine, branch: &str) -> WireStatus {
        engine
            .apply_wire(WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".to_string(),
                branch: branch.to_string(),
            })
            .expect("the change is taken")
            .status
            .expect("a synchronous status")
    }

    /// The change answers with a keyed busy, holds the project folder against
    /// the other two operations that switch it (each refused with a sentence
    /// naming the change), and its final replaces the busy, saves the base and
    /// releases the folder.
    #[test]
    fn change_base_branch_busy_is_keyed_and_holds_the_folder_until_it_finishes() {
        let (repo, mut engine, _tmp) = change_base_fixture();

        let busy = change_base(&mut engine, "trunk");
        assert_eq!(busy.tone, "busy");
        assert_eq!(
            busy.message,
            "Changing the base branch of project \"p1-name\" to \"trunk\"..."
        );
        let key = busy.key.clone().expect("the busy is keyed");
        assert!(key.starts_with("op-"), "{key}");
        assert!(engine.pending_change_base_ops.contains_key(&key));
        let path = repo.path().to_string_lossy().into_owned();
        assert_eq!(
            engine.project_folder_action(&path),
            Some(crate::engine::ProjectFolderAction::ChangeBaseBranch)
        );

        for command in [
            WireCommand::PullProject {
                project_id: "p1".to_string(),
            },
            WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".to_string(),
            },
            WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".to_string(),
                branch: "trunk".to_string(),
            },
        ] {
            let refusal = engine
                .apply_wire(command.clone())
                .expect("a refusal is a status")
                .status
                .expect("the refusal");
            assert_eq!(refusal.tone, "warning", "{command:?}");
            assert_eq!(
                refusal.message,
                "dux is already changing the base branch for project \"p1-name\". Wait for it \
                 to finish; its result will say where the project's worktrees branch from.",
                "{command:?}"
            );
        }

        let statuses = drive_change_base(&mut engine);
        let done = statuses.last().expect("the final");
        assert_eq!(done.tone, "info");
        assert_eq!(
            done.key.as_deref(),
            Some(key.as_str()),
            "it replaces the busy"
        );
        assert_eq!(
            done.message,
            "Checked out \"trunk\" for project \"p1-name\". New worktrees branch from \"trunk\" now."
        );
        assert!(engine.pending_change_base_ops.is_empty());
        assert_eq!(engine.project_folder_action(&path), None);
        assert_eq!(current_git_branch(repo.path()), "trunk");
        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("trunk"),
            "the base moved in memory"
        );
        let stored = engine
            .session_store
            .load_projects()
            .expect("load")
            .into_iter()
            .find(|p| p.id == "p1")
            .and_then(|p| p.leading_branch);
        assert_eq!(stored.as_deref(), Some("trunk"), "and in SQLite");
    }

    /// While a checkout or a pull holds the folder, a change is refused and
    /// told which one it is waiting for, and nothing is registered for it.
    #[test]
    fn change_base_branch_is_refused_while_a_checkout_or_a_pull_holds_the_folder() {
        for (running, phrase) in [
            (
                crate::engine::ProjectFolderAction::CheckoutDefaultBranch,
                "checking out the default branch",
            ),
            (crate::engine::ProjectFolderAction::Pull, "pulling"),
        ] {
            let (repo, mut engine, _tmp) = change_base_fixture();
            let path = repo.path().to_string_lossy().into_owned();
            engine
                .begin_project_folder_action(&path, "p1-name", running)
                .expect("the folder is free");

            let refusal = change_base(&mut engine, "trunk");

            assert_eq!(refusal.tone, "warning");
            assert_eq!(
                refusal.message,
                format!(
                    "dux is already {phrase} for project \"p1-name\". Wait for it to finish; its \
                     result will say where the project's worktrees branch from."
                )
            );
            assert!(engine.pending_change_base_ops.is_empty());
            assert_eq!(engine.project_folder_action(&path), Some(running));
            assert_eq!(current_git_branch(repo.path()), "feature");
        }
    }

    #[test]
    fn apply_wire_change_project_base_branch_refuses_what_it_can_answer_without_git() {
        let (mut engine, _tmp) = test_engine();
        let mut missing = sample_project("gone", "/nonexistent/dux-project");
        missing.path_missing = true;
        engine.projects.push(missing);
        engine
            .projects
            .push(sample_project("p1", "/nonexistent/dux-p1"));

        let unknown = engine
            .apply_wire(WireCommand::ChangeProjectBaseBranch {
                project_id: "ghost".to_string(),
                branch: "main".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(unknown.to_string().contains("unknown project"), "{unknown}");

        let gone = engine
            .apply_wire(WireCommand::ChangeProjectBaseBranch {
                project_id: "gone".to_string(),
                branch: "main".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            gone.to_string(),
            "Cannot change base branch: path not found for \"gone-name\""
        );

        let empty = engine
            .apply_wire(WireCommand::ChangeProjectBaseBranch {
                project_id: "p1".to_string(),
                branch: "  ".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            empty.to_string(),
            "Choose a branch to change the base of project \"p1-name\" to."
        );
        assert!(engine.pending_change_base_ops.is_empty());
        assert_eq!(engine.project_folder_action("/nonexistent/dux-p1"), None);
    }

    /// The worker checks the branch against the listing, so a name that is no
    /// longer a branch (or never was one git accepts) is refused there, and
    /// the folder and the base stay where they were.
    #[test]
    fn a_change_to_a_branch_that_is_not_listed_is_refused_and_keeps_the_base() {
        for branch in ["nope", "--detach"] {
            let (repo, mut engine, _tmp) = change_base_fixture();
            change_base(&mut engine, branch);

            let statuses = drive_change_base(&mut engine);

            let refusal = statuses.last().expect("the final");
            assert_eq!(refusal.tone, "error");
            assert!(
                !refusal.sticky,
                "picking again from a fresh list is the fix"
            );
            assert_eq!(
                refusal.message,
                format!(
                    "Can't change the base branch of project \"p1-name\" to \"{branch}\": no local \
                     branch or branch on origin has that name any more. Open the branch list \
                     again and pick from what is there now."
                )
            );
            assert_eq!(current_git_branch(repo.path()), "feature");
            assert_eq!(
                engine.projects[0].leading_branch.as_deref(),
                Some("feature")
            );
            assert_eq!(
                engine.project_folder_action(&repo.path().to_string_lossy()),
                None
            );
        }
    }

    /// A change whose new base SQLite will not save ends with the sticky save
    /// error, advising this action rather than the default-branch checkout, and
    /// the base stays what it was.
    #[test]
    fn a_change_whose_base_cannot_be_saved_resolves_with_the_sticky_error() {
        let (repo, mut engine, _tmp) = unstored_change_base_fixture();
        change_base(&mut engine, "trunk");

        let statuses = drive_change_base(&mut engine);

        let status = statuses.last().expect("the final");
        assert_eq!(status.tone, "error");
        assert!(status.sticky);
        assert!(
            status.message.starts_with(
                "The folder of project \"p1-name\" is on \"trunk\", but new worktrees still \
                 branch from \"feature\" because dux could not save the new base ("
            ),
            "{}",
            status.message
        );
        assert!(
            status
                .message
                .ends_with(" Change the base branch again once the problem is fixed."),
            "{}",
            status.message
        );
        assert_eq!(current_git_branch(repo.path()), "trunk");
        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
    }

    /// Picking the branch the folder is already on, which already is the base,
    /// changes nothing and says so rather than claiming a checkout.
    #[test]
    fn a_change_to_the_current_base_and_folder_branch_says_nothing_needed_to_change() {
        let (repo, mut engine, _tmp) = change_base_fixture();
        change_base(&mut engine, "feature");

        let statuses = drive_change_base(&mut engine);

        let status = statuses.last().expect("the final");
        assert_eq!(status.tone, "info");
        assert_eq!(
            status.message,
            "Project \"p1-name\" already branches from \"feature\", and its folder is on it."
        );
        assert_eq!(current_git_branch(repo.path()), "feature");
    }

    #[test]
    fn checkout_default_branch_resolves_op_with_keyed_success() {
        // Drive the full two-worker chain (inspect → switch): the success final
        // replaces the busy on the same op id, with the byte-identical message.
        let (_origin, _clone, work) = clone_repo_on_feature_branch("main");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &work.to_string_lossy());
        // Force the Known-default path: no stored leading branch, so worker 1
        // resolves the default branch from the clone's origin/HEAD.
        project.leading_branch = None;
        project.path_missing = false;
        // Stored the way an add leaves it, so recording the base has a row.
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
                env: BTreeMap::default(),
            })
            .expect("seed the project row");
        engine.projects.push(project);

        let busy = engine
            .apply_wire(WireCommand::CheckoutProjectDefaultBranch {
                project_id: "p1".into(),
            })
            .expect("apply")
            .status
            .expect("busy");
        let busy_key = busy.key.clone().expect("checkout busy must be keyed");

        // Worker 1 (inspection) → DispatchProjectDefaultBranchCheckout reaction →
        // the followup spawns worker 2 (the switch).
        let ev1 = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("inspection event");
        let r1 = engine.process_worker_event(ev1);
        let _ = engine.drive_checkout_followup(&r1);

        // Worker 2 (switch) completion resolves the op into the keyed final.
        let ev2 = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("switch event");
        let r2 = engine.process_worker_event(ev2);
        let statuses = wire_statuses_from_reaction(&r2);
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "info");
        // The project had no recorded base, so the checkout records one and
        // says so.
        assert_eq!(
            status.message,
            "Checked out \"main\" for project \"p1-name\". New worktrees branch from \"main\" now."
        );
        assert_eq!(
            status.key.as_deref(),
            Some(busy_key.as_str()),
            "the checkout final must reuse the busy's op id"
        );
        assert!(
            !engine.pending_web_checkout_ops.contains_key(&busy_key),
            "the checkout op must be consumed once resolved"
        );
        assert_eq!(current_git_branch(&work), "main");
    }

    #[test]
    fn create_agent_surfaces_created_op_id_for_correlation() {
        // A synchronous create dispatch returns its create op id in the outcome so
        // a REST handler can correlate ITS exact new session race-free (rather than
        // a set-difference that could pick a concurrent create's session). The op
        // id is also the key under which the create op is registered.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", &repo.path().to_string_lossy());
        engine.projects.push(project);

        let outcome = engine
            .apply_wire_operation(
                WireCommand::CreateAgent {
                    project_id: "p1".to_string(),
                    name: "my-agent".to_string(),
                    copy_uncommitted_changes: None,
                    use_existing_branch: false,
                    name_checked: None,
                },
                crate::operations::OperationKind::AgentCreate,
            )
            .expect("dispatch create");

        // The record following this create is the one that holds the guard
        // against the next create, until the guard clears.
        assert_eq!(
            engine.operations.create_guard_record(),
            outcome.operation_id
        );
        assert!(outcome.operation_id.is_some());

        let op_id = outcome
            .created_op_id
            .expect("a synchronous create must surface its op id");
        assert!(op_id.starts_with("op-"), "got {op_id:?}");
        assert!(
            engine.pending_create_ops.contains_key(&op_id),
            "the create op must be registered under the surfaced id"
        );

        engine.clear_in_flight(&crate::engine::InFlightKey::CreateAgent);
        assert_eq!(engine.operations.create_guard_record(), None);

        // A non-create command surfaces no create op id, so the handler never
        // mistakes a plain command's outcome for a create to correlate.
        let other = engine
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: true })
            .expect("toggle changes pane");
        assert_eq!(other.created_op_id, None);
    }

    /// Attaching adds beside what the agent has, and every pull-request
    /// change answers with exactly one status, read from its wire shape.
    #[test]
    fn attaching_adds_and_every_pull_request_change_answers_once() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let session = sample_session("s1", "p1", "feat");
        engine
            .session_store
            .upsert_session(&session)
            .expect("persist session");
        engine.sessions.push(session);

        for (owner_repo, number) in [("fork/r", 12), ("o/r", 13)] {
            let outcome = engine
                .apply_wire(WireCommand::AttachPullRequest {
                    session_id: "s1".to_string(),
                    host: "GitHub.com".to_string(),
                    owner_repo: owner_repo.to_string(),
                    number,
                    title: "Pinned".to_string(),
                    state: "OPEN".to_string(),
                    url: format!("https://github.com/{owner_repo}/pull/{number}"),
                })
                .expect("attach");
            let status = outcome.status.expect("attach confirmation");
            assert_eq!(status.tone, "info");
            assert!(
                status.message.contains(&format!("#{number}")),
                "got {:?}",
                status.message
            );
        }
        let stored = engine.session_store.attached_prs_for_tests();
        let mut numbers: Vec<u64> = stored.iter().map(|pr| pr.pr_number).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, vec![12, 13], "the second attach adds");
        assert!(
            stored.iter().all(|pr| pr.host == "github.com"),
            "hosts are lowercased at the boundary"
        );

        let commands = [
            r#"{"command":"detach_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"fork/r","number":12}}}"#,
            r#"{"command":"hide_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":13}}}"#,
            r#"{"command":"show_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":13}}}"#,
            r#"{"command":"set_pull_request_sort","args":{"session_id":"s1","mode":"manual"}}"#,
            r#"{"command":"set_pull_request_sort","args":{"session_id":"s1","mode":"auto"}}"#,
            r#"{"command":"move_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":13},"to":"top"}}"#,
            r#"{"command":"move_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":13},"to":1}}"#,
            r#"{"command":"reorder_pull_requests","args":{"session_id":"s1","order":[{"host":"github.com","owner_repo":"o/r","number":13}]}}"#,
        ];
        for json in commands {
            let command: WireCommand = serde_json::from_str(json).expect(json);
            let outcome = engine.apply_wire(command).expect(json);
            let status = outcome.status.expect(json);
            assert_eq!(status.tone, "info", "{json}: {}", status.message);
        }
        assert_eq!(
            engine
                .agent_prs
                .get("s1")
                .map(|rows| rows.iter().map(|row| row.number).collect::<Vec<_>>()),
            Some(vec![13]),
            "the detach took the attached-only one off"
        );
        assert_eq!(
            engine.pr_sort_mode("s1"),
            crate::pr_list::PrSortMode::Automatic
        );
    }

    /// An attach the session database cannot take answers by whether the change
    /// holds in memory: half saved with the integration on, failed with it off,
    /// and never as the attach having failed when it is still there.
    #[test]
    fn an_attach_the_store_cannot_take_answers_by_whether_it_holds() {
        for (integration, not_made, holds) in [
            (true, crate::wire::NotMade::HalfSaved, true),
            (false, crate::wire::NotMade::Failed, false),
        ] {
            let (mut engine, _tmp) = test_engine();
            engine.github_integration_enabled = integration;
            let session = sample_session("s1", "p1", "feat");
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
            engine.session_store.run_sql_for_tests(
                "create trigger refuse_pr_writes before insert on session_pull_requests \
                 begin select raise(fail, 'disk full'); end; \
                 create trigger refuse_pr_deletes before delete on session_pull_requests \
                 begin select raise(fail, 'disk full'); end;",
            );

            let outcome = engine
                .apply_wire(WireCommand::AttachPullRequest {
                    session_id: "s1".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    number: 12,
                    title: "Pinned".to_string(),
                    state: "OPEN".to_string(),
                    url: String::new(),
                })
                .expect("the dispatch answers rather than refusing");

            assert_eq!(
                outcome.not_made,
                Some(not_made),
                "integration {integration}"
            );
            let status = outcome.status.expect("the failure sentence");
            assert_eq!(status.tone, "error", "integration {integration}");
            assert!(
                status.message.starts_with("Could not save the change"),
                "integration {integration}: {}",
                status.message
            );
            assert!(
                status.message.contains("It holds until dux restarts.") == holds,
                "integration {integration}: {}",
                status.message
            );
            let attached = engine
                .agent_prs
                .get("s1")
                .is_some_and(|rows| rows.iter().any(|row| row.number == 12 && row.attached));
            assert_eq!(attached, holds, "integration {integration}");
        }
    }

    /// Every pull-request change refuses a session that is not there, so the
    /// REST layer can map the message onto a 404 the way its siblings do.
    #[test]
    fn every_pull_request_change_refuses_an_unknown_session() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let pr = crate::viewmodel::PrKeyView {
            host: "github.com".to_string(),
            owner_repo: "o/r".to_string(),
            number: 1,
        };
        let session_id = || "ghost".to_string();
        for command in [
            WireCommand::DetachPullRequest {
                session_id: session_id(),
                pr: pr.clone(),
            },
            WireCommand::HidePullRequest {
                session_id: session_id(),
                pr: pr.clone(),
            },
            WireCommand::ShowPullRequest {
                session_id: session_id(),
                pr: pr.clone(),
            },
            WireCommand::SetPullRequestSort {
                session_id: session_id(),
                mode: PullRequestSort::Manual,
            },
            WireCommand::MovePullRequest {
                session_id: session_id(),
                pr: pr.clone(),
                to: PullRequestMove::Named(PullRequestMoveNamed::Top),
            },
            WireCommand::ReorderPullRequests {
                session_id: session_id(),
                order: vec![pr.clone()],
            },
        ] {
            let err = engine
                .apply_wire(command)
                .expect_err("a vanished session must refuse");
            assert!(err.to_string().contains("unknown session"), "got {err:#}");
        }
    }

    /// The stored pin's host must be byte-identical to what the sync planner
    /// derives: empty means github.com and everything is lowercased. A raw
    /// wire command can carry any spelling, and an unnormalized stored host
    /// would never match the planner's query target, so the pin would never
    /// refresh.
    #[test]
    fn attach_pull_request_normalizes_the_stored_host_like_the_planner() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        engine
            .apply_pr_attach("s1", "", "o/r", 1, "", "OPEN", "")
            .expect("attach with an empty host");
        assert_eq!(
            engine.attached_pr("s1").map(|p| p.host.as_str()),
            Some("github.com"),
            "an empty host stores as github.com"
        );

        engine
            .apply_pr_attach("s1", "GitHub.Example.COM ".trim(), "o/r", 2, "", "OPEN", "")
            .expect("attach with a capitalised host");
        assert_eq!(
            engine
                .agent_prs
                .get("s1")
                .and_then(|rows| rows.iter().find(|row| row.number == 2))
                .map(|p| p.host.as_str()),
            Some("github.example.com"),
            "hosts store lowercased"
        );
    }

    #[test]
    fn attach_pull_request_refuses_an_unknown_session_and_an_unknown_state() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let err = engine
            .apply_wire(WireCommand::AttachPullRequest {
                session_id: "ghost".to_string(),
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                number: 1,
                title: String::new(),
                state: "OPEN".to_string(),
                url: String::new(),
            })
            .expect_err("a vanished session must refuse the attach");
        assert!(err.to_string().contains("ghost"), "got {err:#}");

        let session = sample_session("s1", "p1", "feat");
        engine
            .session_store
            .upsert_session(&session)
            .expect("persist session");
        engine.sessions.push(session);
        let err = engine
            .apply_wire(WireCommand::AttachPullRequest {
                session_id: "s1".to_string(),
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                number: 1,
                title: String::new(),
                state: "DRAFT".to_string(),
                url: String::new(),
            })
            .expect_err("only OPEN/MERGED/CLOSED are storable states");
        assert!(err.to_string().contains("DRAFT"), "got {err:#}");
        assert!(engine.agent_prs.values().flatten().all(|row| !row.attached));
    }

    #[test]
    fn dispatch_attach_pull_request_mints_one_keyed_op_spanning_resolve_and_attach() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let (op_id, pending) = engine
            .dispatch_attach_pull_request("s1", "#42")
            .expect("dispatch");
        assert_eq!(pending.tone, StatusTone::Busy);
        assert_eq!(pending.key.as_deref(), Some(op_id.as_str()));
        assert!(engine.pending_pr_attach_ops.contains_key(&op_id));

        // A second attach for the same session while the first is still
        // resolving is refused as busy, not queued behind it.
        let err = engine
            .dispatch_attach_pull_request("s1", "#43")
            .expect_err("one attach at a time per agent");
        assert!(
            err.to_string()
                .contains(crate::engine::PR_ATTACH_IN_FLIGHT_MARKER),
            "got {err:#}",
        );

        // Gated exactly like the new-agent-from-PR flow. Resolve the pending
        // attach first so this asserts the gh gate rather than the busy guard.
        engine.clear_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string()));
        engine.gh_status = crate::model::GhStatus::NotInstalled;
        let err = engine
            .dispatch_attach_pull_request("s1", "#42")
            .expect_err("no gh, no attach");
        assert!(err.to_string().contains("gh CLI"), "got {err:#}");
    }

    /// An attach whose lookup worker cannot start ends its busy with the
    /// reason and lets the agent's pull-request actions run again.
    #[test]
    fn an_attach_whose_worker_cannot_start_ends_with_the_reason() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        crate::engine::fail_next_worker_spawn();
        let (op_id, _pending) = engine
            .dispatch_attach_pull_request("s1", "#42")
            .expect("dispatch");
        let event = engine.worker_rx.try_recv().expect("the failure is queued");
        let reaction = engine.process_worker_event(event);
        let crate::engine::EventReaction::Status(status) = reaction else {
            panic!("expected a final, got {reaction:?}");
        };
        assert_eq!(status.key.as_deref(), Some(op_id.as_str()));
        assert_eq!(status.tone, StatusTone::Error, "{status:?}");
        assert!(
            status.message.contains("injected test failure"),
            "{status:?}"
        );
        assert!(!engine.is_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string())));
    }

    /// While an attach is resolving, a change to the same agent's pull
    /// requests is refused outright with an honest message instead of racing
    /// the attach's own write.
    #[test]
    fn a_pending_attach_blocks_the_other_pull_request_changes_for_the_same_session() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let other = sample_session("s2", "p1", "other");
        engine.session_store.upsert_session(&other).unwrap();
        engine.sessions.push(other);

        engine
            .dispatch_attach_pull_request("s1", "#42")
            .expect("dispatch");
        assert!(engine.is_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string())));

        let err = engine
            .set_pull_request_sort("s1", crate::pr_list::PrSortMode::Manual)
            .expect_err("a change must not race a resolving attach");
        assert!(
            err.to_string()
                .contains(crate::engine::PR_ATTACH_IN_FLIGHT_MARKER),
            "got {err:#}",
        );
        assert_eq!(
            engine.pr_sort_mode("s1"),
            crate::pr_list::PrSortMode::Automatic,
            "the refused change wrote nothing"
        );

        // The block is per session: another agent's PR operations are untouched.
        engine
            .set_pull_request_sort("s2", crate::pr_list::PrSortMode::Manual)
            .expect("an unrelated agent still changes");
    }

    /// Every attach dispatch ends in exactly one `PullRequestAttachResolved`,
    /// and that arm is what unblocks the session. Both outcomes clear it: a
    /// successful attach and a failed lookup.
    #[test]
    fn an_attach_resolution_unblocks_the_session_on_success_and_on_failure() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let (op_id, _) = engine
            .dispatch_attach_pull_request("s1", "#12")
            .expect("dispatch");
        engine.process_worker_event(crate::worker::WorkerEvent::PullRequestAttachResolved {
            session_id: "s1".to_string(),
            result: Ok(crate::worker::ResolvedAttachPullRequest {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                number: 12,
                title: "Pinned".to_string(),
                state: "OPEN".to_string(),
                project_remote: None,
            }),
            status_op_id: Some(op_id),
        });
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string())),
            "a landed attach unblocks the session"
        );
        engine
            .detach_pull_request("s1", &crate::model::PrKey::new("github.com", "o/r", 12))
            .expect("detach works again once the attach has landed");

        // The failure path: a lookup that never found a PR must unblock too,
        // and the user's very next act is typically the detach they were
        // refused, so that interleaving is exercised directly.
        let (op_id, _) = engine
            .dispatch_attach_pull_request("s1", "#99")
            .expect("dispatch");
        engine.process_worker_event(crate::worker::WorkerEvent::PullRequestAttachResolved {
            session_id: "s1".to_string(),
            result: Err("no such pull request".into()),
            status_op_id: Some(op_id),
        });
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string())),
            "a failed attach unblocks the session as surely as a successful one"
        );
        engine
            .set_pull_request_sort("s1", crate::pr_list::PrSortMode::Manual)
            .expect("a change immediately after a failed attach");
    }

    /// The fallback resolution path (no keyed op id, or an op id the map no
    /// longer holds) still has to unblock the session: the clear is keyed on
    /// the purpose's session id, never on the op id.
    #[test]
    fn an_attach_resolution_without_its_keyed_op_still_unblocks_the_session() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let (op_id, _) = engine
            .dispatch_attach_pull_request("s1", "#12")
            .expect("dispatch");
        engine.pending_pr_attach_ops.remove(&op_id);
        engine.process_worker_event(crate::worker::WorkerEvent::PullRequestAttachResolved {
            session_id: "s1".to_string(),
            result: Err("no such pull request".into()),
            status_op_id: None,
        });
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::PrAttach("s1".to_string())),
            "the op-id-missing fallback clears the guard too"
        );
    }

    /// The engine-side attach arm: a resolved lookup applies the pin and the
    /// SAME keyed op carries the final; a session deleted mid-lookup attaches
    /// nothing (the real vanished-session guard for both surfaces).
    #[test]
    fn pr_attach_resolution_applies_the_pin_or_drops_a_vanished_session() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let (op_id, _) = engine
            .dispatch_attach_pull_request("s1", "#12")
            .expect("dispatch");

        let resolved = crate::worker::ResolvedAttachPullRequest {
            host: "github.com".to_string(),
            owner_repo: "forker/Hello-World".to_string(),
            number: 12,
            title: "Pinned".to_string(),
            state: "OPEN".to_string(),
            project_remote: Some(crate::git::GitHubRemote {
                host: "GitHub.com".to_string(),
                owner_repo: "Forker/hello-world".to_string(),
            }),
        };
        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::PullRequestAttachResolved {
                session_id: "s1".to_string(),
                result: Ok(resolved.clone()),
                status_op_id: Some(op_id.clone()),
            });
        let statuses = wire_statuses_from_reaction(&reaction);
        let final_status = statuses.last().expect("keyed final");
        assert_eq!(final_status.tone, "info");
        assert_eq!(final_status.key.as_deref(), Some(op_id.as_str()));
        assert!(
            final_status.message.starts_with("Attached #12 to "),
            "the agent with nothing found learns its own repository from the lookup: \
             {final_status:?}"
        );
        assert!(engine.spine().sessions[0].prs[0].own_repo);
        assert_eq!(
            engine.spine().sessions[0]
                .own_repository
                .as_ref()
                .map(|own| own.owner_repo.as_str()),
            Some("Forker/hello-world"),
            "the list's search needs the repository the lookup learned"
        );
        assert!(!engine.pending_pr_attach_ops.contains_key(&op_id));
        assert_eq!(engine.attached_pr("s1").map(|p| p.number), Some(12));
        assert_eq!(engine.shown_pr("s1").map(|p| p.number), Some(12));
        assert_eq!(engine.session_store.attached_prs_for_tests().len(), 1);

        // Session deleted mid-lookup: nothing is attached, the operation ends
        // with its spinner retired and no sentence (an answer about an agent
        // that is gone is nobody's news), and no orphan row is written for the
        // dead id.
        engine.clear_agent_prs();
        engine
            .session_store
            .replace_agent_prs("s1", &[], &crate::model::PrPrefs::default())
            .unwrap();
        let (op_id, _) = engine
            .dispatch_attach_pull_request("s1", "#12")
            .expect("dispatch");
        engine.sessions.clear();
        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::PullRequestAttachResolved {
                session_id: "s1".to_string(),
                result: Ok(resolved),
                status_op_id: Some(op_id.clone()),
            });
        assert!(
            wire_statuses_from_reaction(&reaction).is_empty(),
            "the browser is told nothing about an agent that is gone"
        );
        assert!(matches!(
            reaction,
            crate::engine::EventReaction::ClearStatus(ref key) if key == &op_id
        ));
        assert!(!engine.pending_pr_attach_ops.contains_key(&op_id));
        assert!(engine.agent_prs.values().flatten().all(|row| !row.attached));
        assert!(
            engine.session_store.attached_prs_for_tests().is_empty(),
            "no override row is written for a dead session id"
        );
    }

    #[test]
    fn create_agent_from_pr_busy_is_keyed() {
        // When gh is available and the project exists, the synchronous busy
        // returned by `CreateAgentFromPr` must carry `pr-lookup:{project_id}`.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "my-agent".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect("dispatch lookup");
        let status = outcome.status.expect("synchronous busy status");
        assert_eq!(status.tone, "busy");
        // The busy now carries the PR-lookup op's opaque correlation id; on
        // success the followup clears it (the create busy takes over), on failure
        // it is resolved to a keyed error.
        let key = status.key.as_deref().expect("PR busy must be keyed");
        assert!(
            key.starts_with("op-"),
            "PR busy must carry the StatusOp's opaque id, got {key:?}"
        );
        assert!(
            engine.pending_web_pr_lookup_ops.contains_key(key),
            "the PR-lookup op must be registered under its busy key"
        );
    }

    #[test]
    fn pr_lookup_failure_resolves_op_with_keyed_error() {
        // A PR-lookup FAILURE resolves its op into a keyed error that REPLACES
        // the busy, so no busy is left stranded.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project);

        let busy_key = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "my-agent".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect("dispatch")
            .status
            .expect("busy")
            .key
            .expect("keyed busy");

        // Simulate the lookup worker reporting a failure carrying the op id (the
        // real worker forwards the id it was spawned with).
        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::PullRequestResolved {
                result: Err("gh pr view failed".into()),
                status_op_id: Some(busy_key.clone()),
            });
        let statuses = wire_statuses_from_reaction(&reaction);
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "error");
        assert_eq!(status.message, "gh pr view failed");
        assert_eq!(
            status.key.as_deref(),
            Some(busy_key.as_str()),
            "the PR-lookup failure must reuse the busy's op id to replace it"
        );
        assert!(
            !engine.pending_web_pr_lookup_ops.contains_key(&busy_key),
            "the PR-lookup op must be consumed once resolved"
        );
    }

    // Clone `origin` (init'd on `default_branch`) into a fresh working tree and
    // check out `feature/x`, so HEAD sits off the KNOWN default. `git clone`
    // sets refs/remotes/origin/HEAD, so `branch_warning_kind` resolves Known.
    // Returns (origin tempdir, clone tempdir, clone working-tree path).
    fn clone_repo_on_feature_branch(
        default_branch: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf) {
        let origin = init_repo_on_feature_branch(default_branch);
        // The helper leaves origin on `feature`; put it back on the default so
        // the clone's origin/HEAD points there.
        let run_in = |dir: &std::path::Path, args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run_in(origin.path(), &["switch", "-q", default_branch]);

        let clone_dir = tempfile::tempdir().expect("clone tempdir");
        let work = clone_dir.path().join("work");
        run_in(
            clone_dir.path(),
            &[
                "clone",
                "-q",
                origin.path().to_string_lossy().as_ref(),
                work.to_string_lossy().as_ref(),
            ],
        );
        run_in(&work, &["switch", "-q", "-c", "feature/x"]);
        (origin, clone_dir, work)
    }

    // Drive the add-project "Check Out & Add" worker chain the way the web actor
    // does: pull worker 2's switch-completion off `worker_rx`, run
    // `process_worker_event`, feed the reaction through both
    // `wire_statuses_from_reaction` (switch FAILURE error) and
    // `drive_add_project_followup` (switch SUCCESS → inline persistence add).
    // The Add path is now inline so no second worker event is drained.
    fn drive_add_project_chain(engine: &mut Engine) -> Vec<WireStatus> {
        let mut statuses = Vec::new();
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("switch worker event");
        let reaction = engine.process_worker_event(event);
        statuses.extend(wire_statuses_from_reaction(&reaction));
        statuses.extend(engine.drive_add_project_followup(&reaction));
        statuses
    }

    fn clone_command(url: &Path, path: &Path, agent_name: &str) -> WireCommand {
        WireCommand::CloneProject {
            url: url.to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            agent_name: Some(agent_name.to_string()),
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: crate::clone_project::UpfrontReviewCopy::default(),
        }
    }

    /// Drive a clone the way the web actor does: the worker's event, the
    /// follow-up that adds the project and dispatches the agent, and, when one
    /// was dispatched, the create to its end.
    fn drive_clone_chain(engine: &mut Engine) -> WebFollowupStatuses {
        drive_clone_chain_with(engine, |_| {})
    }

    /// [`drive_clone_chain`], letting `edit` change the worker's reaction
    /// before the follow-up runs, to stand in for the world moving between them.
    fn drive_clone_chain_with(
        engine: &mut Engine,
        edit: impl FnOnce(&mut EventReaction),
    ) -> WebFollowupStatuses {
        // Whatever an earlier agent still reports is processed on the way, as a
        // surface would.
        let event = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("the clone worker's event");
            if matches!(event, WorkerEvent::RepositoryCloned { .. }) {
                break event;
            }
            engine.process_worker_event(event);
        };
        let mut reaction = engine.process_worker_event(event);
        edit(&mut reaction);
        let mut chain = engine.drive_clone_followup(&reaction);
        chain
            .statuses
            .extend(wire_statuses_from_reaction(&reaction));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !engine.pending_create_ops.is_empty() {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the create settles in time");
            let reaction = engine.process_worker_event(event);
            chain
                .statuses
                .extend(wire_statuses_from_reaction(&reaction));
        }
        chain
    }

    /// The statuses that end something, not the spinners.
    fn finals(chain: &WebFollowupStatuses) -> Vec<&WireStatus> {
        chain.statuses.iter().filter(|s| s.tone != "busy").collect()
    }

    /// What a `gh pr view` of pull request 7 prints for a branch.
    fn pull_request_json(head_branch: &str) -> String {
        format!(
            r#"{{"number":7,"title":"Add the thing","state":"OPEN","headRefName":"{head_branch}"}}"#
        )
    }

    /// A pull request clone of `owner_repo` into `path`; any address a client
    /// sends is ignored, so this one is deliberately wrong.
    fn pull_request_clone_command(
        owner_repo: &str,
        path: &Path,
        name: Option<&str>,
    ) -> WireCommand {
        WireCommand::CloneProject {
            url: "https://example.invalid/not-this.git".to_string(),
            path: path.to_string_lossy().into_owned(),
            agent_name: name.map(str::to_string),
            random_name: false,
            pull_request: Some(crate::pr_reference::PullRequestCloneTarget {
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
                number: 7,
            }),
            add_existing: false,
            review_copy: crate::clone_project::UpfrontReviewCopy::default(),
        }
    }

    /// `command` with the agreement to a review copy of `reason` given before
    /// the clone, as a dialog that showed the warning sends it.
    fn agreeing_to_a_copy_for(
        mut command: WireCommand,
        reason: &str,
        branch: Option<&str>,
    ) -> WireCommand {
        if let WireCommand::CloneProject { review_copy, .. } = &mut command {
            *review_copy = crate::clone_project::UpfrontReviewCopy {
                agreed: true,
                reason: Some(reason.to_string()),
                branch: branch.map(str::to_string),
                by_flag: false,
            };
        }
        command
    }

    /// A `gh` whose pull request has head branch `head_branch` and whose
    /// repository's default branch is `default_branch`.
    fn gh_with_default_branch(dir: &Path, head_branch: &str, default_branch: &str) -> PathBuf {
        crate::gh::probe_test_support::stand_in_gh(
            dir,
            &format!(
                "case \"$1\" in\n  repo) {} ;;\n  *) {} ;;\nesac",
                gh_prints(&format!(
                    r#"{{"defaultBranchRef":{{"name":"{default_branch}"}}}}"#
                )),
                gh_prints(&pull_request_json(head_branch)),
            ),
        )
    }

    /// [`pull_request_clone_command`] for a folder that already holds a
    /// checkout of the repository, which becomes the project.
    fn pull_request_add_command(owner_repo: &str, path: &Path, name: Option<&str>) -> WireCommand {
        match pull_request_clone_command(owner_repo, path, name) {
            WireCommand::CloneProject {
                url,
                path,
                agent_name,
                random_name,
                pull_request,
                ..
            } => WireCommand::CloneProject {
                url,
                path,
                agent_name,
                random_name,
                pull_request,
                add_existing: true,
                review_copy: crate::clone_project::UpfrontReviewCopy::default(),
            },
            other => other,
        }
    }

    /// A working copy of acme/widget at `root/name`, made from `remote` and
    /// told its origin is the GitHub address, left on a branch of its own with
    /// an untracked file, the way a user's hand-made checkout is. `shape` is
    /// space-separated words that change it: `no-head` removes the record of
    /// the remote's default branch, `single-branch` clones only `feature`,
    /// `detached` leaves HEAD on no branch, `no-main` deletes the local `main`,
    /// and `unborn` is a fresh repository with that origin and no commits.
    fn checkout_of_widget(root: &Path, name: &str, remote: &Path, shape: &str) -> PathBuf {
        let dir = root.join(name);
        let has = |word: &str| shape.split(' ').any(|w| w == word);
        let git = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        let path = dir.to_string_lossy().into_owned();
        let source = remote.to_string_lossy().into_owned();
        if has("unborn") {
            git(&["init", "-q", "-b", "feature", &path]);
            git(&["-C", &path, "remote", "add", "origin", "x"]);
        } else if has("single-branch") {
            git(&[
                "clone",
                "-q",
                "--single-branch",
                "-b",
                "feature",
                &source,
                &path,
            ]);
        } else {
            git(&["clone", "-q", &source, &path]);
        }
        let in_dir = |args: &[&str]| {
            let mut all = vec!["-C", path.as_str()];
            all.extend_from_slice(args);
            git(&all);
        };
        in_dir(&[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/widget.git",
        ]);
        if has("detached") {
            in_dir(&["switch", "-q", "--detach"]);
        } else if !has("single-branch") && !has("unborn") {
            in_dir(&["switch", "-q", "-c", "feature"]);
        }
        if has("no-main") {
            in_dir(&["branch", "-q", "-D", "main"]);
        }
        if has("no-head") {
            in_dir(&["remote", "set-head", "origin", "-d"]);
        }
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        dir
    }

    /// Let `engine` clone pull requests of acme/widget: `gh` is signed in to
    /// github.com and is the stand-in script `gh`, and git reaches `remote`
    /// for the address dux builds.
    fn serve_pull_requests(engine: &mut Engine, gh: &Path, remote: &Path) {
        enable_gh(engine);
        engine.set_github_host_policy(crate::gh::GithubHostPolicy::Hosts(
            ["github.com".to_string()].into(),
        ));
        engine.gh_probe.program = gh.into();
        engine.clones.git_env = vec![
            ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
            (
                "GIT_CONFIG_KEY_0".to_string(),
                format!("url.{}.insteadOf", remote.display()),
            ),
            (
                "GIT_CONFIG_VALUE_0".to_string(),
                "https://github.com/acme/widget.git".to_string(),
            ),
        ];
    }

    /// A shell fragment printing `json` as `gh pr view` does.
    fn gh_prints(json: &str) -> String {
        format!("printf '%s' '{json}'")
    }

    /// [`bare_remote_with_commit`] plus a pull request 7 on a commit of its
    /// own, which no branch of the remote has. Returns the remote and that
    /// commit.
    fn remote_with_pull_request(dir: &Path) -> (PathBuf, String) {
        let remote = crate::git::test_support::bare_remote_with_commit(dir);
        let seed = dir.join("seed");
        let git = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .arg("-C")
                .arg(&seed)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["commit", "-q", "--allow-empty", "-m", "pull request work"]);
        git(&[
            "push",
            "-q",
            &remote.to_string_lossy(),
            "HEAD:refs/pull/7/head",
        ]);
        let commit = git(&["rev-parse", "HEAD"]);
        (remote, commit)
    }

    #[test]
    fn wire_add_project_checkout_default_deserializes() {
        let json = r#"{"command":"add_project_checkout_default","args":{"path":"/repo","name":"My Project"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::AddProjectCheckoutDefault {
                path: "/repo".to_string(),
                name: "My Project".to_string(),
                checked: None,
            }
        );
    }

    /// A tempdir repo initialized with `git init` but no commit (unborn HEAD).
    fn init_unborn_repo_dir() -> crate::test_scratch::ScratchDir {
        let dir = crate::test_scratch::ScratchDir::new();
        let run = |args: &[&str]| {
            assert!(
                crate::git::test_support::git_command()
                    .args(args)
                    .current_dir(dir.path())
                    .status()
                    .expect("spawn git")
                    .success(),
                "git {args:?} failed"
            );
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "test"]);
        dir
    }

    #[test]
    fn apply_wire_create_initial_commit_bootstraps_then_adds() {
        let repo = init_unborn_repo_dir();
        let path = repo.path().to_string_lossy().into_owned();
        let (mut engine, _tmp) = test_engine();

        engine
            .apply_wire(WireCommand::AddProjectCreateInitialCommit {
                path: path.clone(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("dispatch initial-commit add");
        // Drive the worker chain (InitialCommitCreated → AddProjectAfterInitialCommit
        // → inline registration) exactly like the checkout-default chain.
        let statuses = drive_add_project_chain(&mut engine);

        assert!(
            crate::git::repo_has_commits(repo.path()),
            "the repo must have a commit after the chain completes"
        );
        assert_eq!(engine.projects.len(), 1, "the project must be registered");
        assert_eq!(engine.projects[0].current_branch, "main");
        assert!(
            statuses.iter().any(|s| s.tone == "info"),
            "a success status must be emitted, got {statuses:?}"
        );
    }

    #[test]
    fn apply_wire_create_initial_commit_rejects_a_concurrent_request() {
        let repo = init_unborn_repo_dir();
        // The in-flight gate is keyed by the CANONICAL path (validation
        // canonicalizes), so pre-mark with the same.
        let canonical = std::fs::canonicalize(repo.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (mut engine, _tmp) = test_engine();
        assert!(
            engine.mark_in_flight(crate::engine::InFlightKey::InitialCommit(canonical)),
            "precondition: gate starts free"
        );

        let res = engine.apply_wire(WireCommand::AddProjectCreateInitialCommit {
            path: repo.path().to_string_lossy().into_owned(),
            name: "Demo".to_string(),
            checked: None,
        });
        assert!(
            res.is_err(),
            "a second concurrent initial-commit request for the same repo must be rejected"
        );
        assert!(
            !crate::git::repo_has_commits(repo.path()),
            "the rejected request must not have committed"
        );

        // A clone holds its destination however it is spelled: a second clone
        // through a symlinked parent with a trailing slash is refused, and so
        // is an init there. A clone into the folder the commit holds is too.
        let tmp = crate::test_scratch::ScratchDir::new();
        let parent = std::fs::canonicalize(tmp.path()).unwrap();
        let link = parent.join("link");
        std::os::unix::fs::symlink(&parent, &link).unwrap();
        let dest = parent.join("dest");
        std::fs::create_dir(&dest).unwrap();
        assert!(engine.mark_in_flight(InFlightKey::Clone(dest.clone())));
        let refusal = engine
            .apply_wire(clone_command(
                Path::new("/srv/remote.git"),
                Path::new(&format!("{}/dest/", link.display())),
                "agent",
            ))
            .map(|_| ())
            .expect_err("a second clone into the destination");
        assert!(refusal.to_string().contains("already cloning"), "{refusal}");
        let init = engine.apply_wire(WireCommand::AddProjectInitRepo {
            path: dest.to_string_lossy().into_owned(),
            name: String::new(),
            checked: None,
        });
        let init = init
            .map(|_| ())
            .expect_err("an init where a clone runs went ahead");
        assert!(init.to_string().contains("cloning"), "{init}");
        assert!(!dest.join(".git").exists());
        let into_commit = engine.apply_wire(clone_command(
            Path::new("/srv/remote.git"),
            repo.path(),
            "agent",
        ));
        assert!(
            into_commit.is_err(),
            "a clone where an initial commit runs went ahead"
        );
    }

    #[test]
    fn apply_wire_init_repo_shares_the_initial_commit_gate() {
        // Catches double-bootstrap races: a second concurrent AddProjectInitRepo
        // for the same path is rejected, and an AddProjectCreateInitialCommit
        // for a path an init flow holds is likewise excluded (shared key).
        let plain = crate::test_scratch::ScratchDir::new();
        let path = plain.path().to_string_lossy().into_owned();
        let (mut engine, _tmp) = test_engine();

        engine
            .apply_wire(WireCommand::AddProjectInitRepo {
                path: path.clone(),
                name: "Adopted".to_string(),
                checked: None,
            })
            .expect("first init-repo dispatch");
        let res = engine.apply_wire(WireCommand::AddProjectInitRepo {
            path: path.clone(),
            name: "Adopted".to_string(),
            checked: None,
        });
        assert!(
            res.is_err(),
            "a second concurrent init-repo request for the same path must be rejected"
        );

        // Cross-exclusion with the commit-only flow: an unborn repo whose path
        // is held by the shared key can't start a commit-only bootstrap.
        let unborn = init_unborn_repo_dir();
        let canonical = std::fs::canonicalize(unborn.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(engine.mark_in_flight(crate::engine::InFlightKey::InitialCommit(canonical)));
        let res = engine.apply_wire(WireCommand::AddProjectCreateInitialCommit {
            path: unborn.path().to_string_lossy().into_owned(),
            name: "Demo".to_string(),
            checked: None,
        });
        assert!(
            res.is_err(),
            "the commit-only flow must be excluded by the shared in-flight key"
        );
        // Drain the first dispatch's worker event so its thread doesn't leak
        // an un-received send into other tests' channels.
        let _ = drive_add_project_chain(&mut engine);
    }

    #[test]
    fn apply_wire_init_repo_clears_the_gate_and_resolves_the_op() {
        // Catches a stranded busy toast plus a permanently locked path.
        // Asserts only outcome-independent invariants (the commit outcome
        // depends on whether this machine has an ambient git identity).
        let plain = crate::test_scratch::ScratchDir::new();
        let path = plain.path().to_string_lossy().into_owned();
        let (mut engine, _tmp) = test_engine();

        let outcome = engine
            .apply_wire(WireCommand::AddProjectInitRepo {
                path: path.clone(),
                name: "Adopted".to_string(),
                checked: None,
            })
            .expect("dispatch init-repo add");
        let busy = outcome.status.expect("a keyed busy status");
        assert_eq!(busy.tone, "busy");

        let statuses = drive_add_project_chain(&mut engine);
        assert!(
            !statuses.is_empty(),
            "the busy must resolve to a final status either way"
        );
        assert!(
            engine.pending_web_add_project_ops.is_empty(),
            "the keyed op must be consumed, not stranded"
        );
        // The gate must be free again whatever the outcome was.
        let canonical = std::fs::canonicalize(plain.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            engine.mark_in_flight(crate::engine::InFlightKey::InitialCommit(canonical)),
            "the in-flight gate must be cleared after the worker completes"
        );

        let tmp = crate::test_scratch::ScratchDir::new();
        let remote = crate::git::test_support::bare_remote_with_commit(tmp.path());
        check_a_clone_adds_its_project_and_agent(&mut engine, tmp.path(), &remote);
        check_a_blank_agent_name_is_a_random_one(&mut engine, tmp.path(), &remote);
        let tools = crate::test_scratch::ScratchDir::new();
        let (pr_remote, pr_commit) = remote_with_pull_request(tools.path());
        check_a_pull_request_clone_runs_on_its_commit(
            &mut engine,
            tmp.path(),
            tools.path(),
            &pr_remote,
            &pr_commit,
        );

        // A folder that already holds a checkout, on a branch of its own,
        // becomes the project with no download: the project leads with the
        // remote's default branch, found in the folder, else asked of the
        // remote, and the agent runs on the pull request's commit while the
        // folder keeps its branch and its files. When neither can say, the
        // folder's branch leads and a warning says it was a guess.
        let gh_dir = tools.path().join("add-gh");
        std::fs::create_dir(&gh_dir).unwrap();
        let gh = crate::gh::probe_test_support::stand_in_gh(
            &gh_dir,
            &gh_prints(&pull_request_json("pr-branch")),
        );
        let nowhere = tools.path().join("nowhere.git");
        let fixture = AddFixture {
            root: std::fs::canonicalize(tmp.path()).unwrap(),
            gh,
            pr_remote,
            pr_commit,
            nowhere,
        };
        for case in [
            ("added-with-head", "", true, "main"),
            ("added-asking-the-remote", "no-head", true, "main"),
            ("added-guessing", "no-head", false, "feature"),
        ] {
            check_an_added_checkout(&fixture, case);
        }

        check_the_branch_an_added_checkout_leads_with(&fixture);

        check_a_stuck_agent_after_a_clone(&mut engine, tmp.path(), &remote);
    }

    /// What the pull request adds in [`apply_wire_init_repo_clears_the_gate_and_resolves_the_op`]
    /// share: the folder the checkouts are made in, the stand-in `gh`, the
    /// remote with the pull request and its commit, and a remote that is not
    /// there.
    struct AddFixture {
        root: PathBuf,
        gh: PathBuf,
        pr_remote: PathBuf,
        pr_commit: String,
        nowhere: PathBuf,
    }

    /// A clone of the local repository `remote` into `tmp` with a commit adds
    /// the project on the remote's default branch and starts the named agent
    /// there, with one final, the create's, and nothing left open.
    fn check_a_clone_adds_its_project_and_agent(engine: &mut Engine, tmp: &Path, remote: &Path) {
        let dest = std::fs::canonicalize(tmp).unwrap().join("cloned");
        let busy = engine
            .apply_wire(clone_command(remote, &dest, "first-agent"))
            .expect("dispatch the clone")
            .status
            .expect("a keyed busy");
        assert_eq!(busy.tone, "busy");
        let chain = drive_clone_chain(engine);
        let project = engine
            .projects
            .iter()
            .find(|p| Path::new(&p.path) == dest)
            .expect("the clone is a project")
            .clone();
        assert_eq!(project.current_branch, "main");
        assert_eq!(project.leading_branch.as_deref(), Some("main"));
        assert_eq!(project.name, "cloned");
        let agents: Vec<_> = engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project.id.as_str()))
            .collect();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].branch_name(), Some("first-agent"));
        let finals = finals(&chain);
        assert_eq!(finals.len(), 1, "{finals:?}");
        assert_eq!(finals[0].tone, "info", "{finals:?}");
        assert_eq!(chain.clear_keys, vec![busy.key.unwrap()]);
        assert!(engine.clones.pending.is_empty());
        assert!(engine.pending_create_ops.is_empty());
        assert!(
            engine.mark_in_flight(InFlightKey::Clone(dest)),
            "the clone's gate must be cleared"
        );
    }

    /// A blank agent name is a random one, as in the New agent dialog,
    /// whether or not a random name was asked for.
    fn check_a_blank_agent_name_is_a_random_one(engine: &mut Engine, tmp: &Path, remote: &Path) {
        let blank = std::fs::canonicalize(tmp).unwrap().join("blank");
        engine
            .apply_wire(WireCommand::CloneProject {
                url: remote.to_string_lossy().into_owned(),
                path: blank.to_string_lossy().into_owned(),
                agent_name: Some("  ".to_string()),
                random_name: false,
                pull_request: None,
                add_existing: false,
                review_copy: crate::clone_project::UpfrontReviewCopy::default(),
            })
            .expect("a blank name is not refused");
        drive_clone_chain(engine);
        let project = engine
            .projects
            .iter()
            .find(|p| Path::new(&p.path) == blank)
            .expect("the clone is a project");
        let names: Vec<&str> = engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project.id.as_str()))
            .filter_map(|s| s.branch_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(crate::git::is_valid_agent_name(names[0]), "{names:?}");
    }

    /// A clone for a pull request ends in an agent on the pull request's own
    /// commit, not on the remote's branch of the same name, and the project
    /// still leads with the remote's default branch.
    fn check_a_pull_request_clone_runs_on_its_commit(
        engine: &mut Engine,
        tmp: &Path,
        tools: &Path,
        pr_remote: &Path,
        pr_commit: &str,
    ) {
        let gh = crate::gh::probe_test_support::stand_in_gh(
            tools,
            &gh_prints(&pull_request_json("feature")),
        );
        serve_pull_requests(engine, &gh, pr_remote);
        let pr_dest = std::fs::canonicalize(tmp).unwrap().join("pr-dest");
        let busy = engine
            .apply_wire(pull_request_clone_command("acme/widget", &pr_dest, None))
            .expect("dispatch the pull request clone")
            .status
            .expect("a keyed busy");
        let chain = drive_clone_chain(engine);
        let project = engine
            .projects
            .iter()
            .find(|p| Path::new(&p.path) == pr_dest)
            .expect("the clone is a project")
            .clone();
        assert_eq!(project.leading_branch.as_deref(), Some("main"));
        let agents: Vec<_> = engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project.id.as_str()))
            .collect();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].branch_name(), Some("feature"));
        let head = crate::git::test_support::git_command()
            .arg("-C")
            .arg(agents[0].directory())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), pr_commit);
        assert_eq!(chain.clear_keys, vec![busy.key.unwrap()]);
        assert!(engine.clones.pending.is_empty());
        assert!(engine.pending_create_ops.is_empty());
    }

    /// One case of adding a checkout for the pull request: its folder name,
    /// its shape, whether the remote answers, and the branch the project
    /// must then lead with.
    fn check_an_added_checkout(fixture: &AddFixture, case: (&str, &str, bool, &str)) {
        let (name, shape, reaches_remote, leads_with) = case;
        let (mut engine, _engine_dir) = test_engine();
        let folder = checkout_of_widget(&fixture.root, name, &fixture.pr_remote, shape);
        serve_pull_requests(
            &mut engine,
            &fixture.gh,
            if reaches_remote {
                &fixture.pr_remote
            } else {
                &fixture.nowhere
            },
        );
        let busy = engine
            .apply_wire(pull_request_add_command("acme/widget", &folder, None))
            .unwrap_or_else(|refused| panic!("{name}: {refused}"))
            .status
            .expect("a keyed busy");
        assert_eq!(
            busy.message,
            format!(
                "Adding {} as a project for pull request #7...",
                folder.display()
            ),
            "{name}"
        );
        let chain = drive_clone_chain(&mut engine);
        let project = engine
            .projects
            .iter()
            .find(|p| Path::new(&p.path) == folder)
            .unwrap_or_else(|| panic!("{name}: the folder is not a project"))
            .clone();
        assert_eq!(project.current_branch, "feature", "{name}");
        assert_eq!(
            project.leading_branch.as_deref(),
            Some(leads_with),
            "{name}"
        );
        let said: Vec<&str> = chain.statuses.iter().map(|s| s.message.as_str()).collect();
        assert!(
            said.iter().all(|message| !message.starts_with("Cloned")),
            "{name}: an add said it cloned: {said:?}"
        );
        let guessed: Vec<_> = chain
            .statuses
            .iter()
            .filter(|s| s.tone == "warning")
            .collect();
        let agents: Vec<_> = engine
            .sessions
            .iter()
            .filter(|s| s.project_id() == Some(project.id.as_str()))
            .collect();
        if reaches_remote {
            assert!(guessed.is_empty(), "{name}: {guessed:?}");
            assert_eq!(agents.len(), 1, "{name}");
            assert_eq!(agents[0].branch_name(), Some("pr-branch"), "{name}");
            let head = crate::git::test_support::git_command()
                .arg("-C")
                .arg(agents[0].directory())
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&head.stdout).trim(),
                fixture.pr_commit,
                "{name}"
            );
            assert_eq!(chain.clear_keys, vec![busy.key.clone().unwrap()], "{name}");
        } else {
            assert_eq!(guessed.len(), 1, "{name}: {guessed:?}");
            assert_eq!(
                guessed[0].message,
                "dux could not learn the default branch of github.com/acme/widget from \
                 its remote, so project \"added-guessing\" leads with \"feature\", the \
                 branch the folder has checked out."
            );
            // The remote that could not answer cannot serve the pull
            // request either: the project stays and says what was done.
            assert!(agents.is_empty(), "{name}");
            let ended = self::finals(&chain);
            let missing = ended.iter().find(|s| s.tone == "error").expect(name);
            assert!(
                missing.message.starts_with(&format!(
                    "Added {} as project \"added-guessing\", but didn't create agent \
                     \"pr-branch\":",
                    folder.display()
                )),
                "{name}: {}",
                missing.message
            );
        }
        assert_the_added_folder_is_kept(&engine, &folder, name);
    }

    /// The checkout `folder` an add for case `name` made a project of keeps its
    /// branch and its files, and nothing about the add is left held in
    /// `engine`.
    fn assert_the_added_folder_is_kept(engine: &Engine, folder: &Path, name: &str) {
        let branch = crate::git::test_support::git_command()
            .arg("-C")
            .arg(folder)
            .args(["symbolic-ref", "--short", "HEAD"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&branch.stdout).trim(),
            "feature",
            "{name}: the folder's branch moved"
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("notes.txt")).unwrap(),
            "mine",
            "{name}"
        );
        assert!(engine.clones.pending.is_empty(), "{name}");
        assert!(
            !engine.is_in_flight(&InFlightKey::CloneRepository(
                "github.com/acme/widget".to_string()
            )),
            "{name}: the repository stayed held"
        );
    }

    /// What an add of a checkout must lead with: (folder name, shape, remote
    /// reachable, project's current branch and leading branch when it is added,
    /// the warning when one is raised, else the end of the refusal).
    type AddedLeading = Result<(&'static str, &'static str, Option<String>), &'static str>;

    /// The cases [`check_the_branch_an_added_checkout_leads_with`] adds, for the
    /// repository `widget`.
    fn added_checkout_leading_branches(
        widget: &str,
    ) -> Vec<(&'static str, &'static str, bool, AddedLeading)> {
        vec![
            (
                "added-single-branch",
                "single-branch",
                true,
                Ok((
                    "feature",
                    "feature",
                    Some(format!(
                        "dux learned that the default branch of {widget} is \"main\", but the \
                         folder has no local branch of that name, so project \
                         \"added-single-branch\" leads with \"feature\", the branch the folder \
                         has checked out."
                    )),
                )),
            ),
            ("added-detached", "detached", true, Ok(("", "main", None))),
            (
                "added-detached-and-guessing",
                "detached no-head",
                false,
                Ok((
                    "",
                    "main",
                    Some(format!(
                        "dux could not learn the default branch of {widget} from its remote, \
                         so project \"added-detached-and-guessing\" leads with \"main\", \
                         because the folder has no branch checked out."
                    )),
                )),
            ),
            (
                "added-detached-with-no-branch-to-lead",
                "detached no-main",
                true,
                Err(
                    "has no branch to lead a project with: HEAD is detached and the folder has \
                     no local branch named main, the remote's default. Check a branch out in \
                     it, then use New agent from PR again. Nothing was added.",
                ),
            ),
            (
                "added-unborn",
                "unborn",
                true,
                Err(
                    "has no commits yet, so there is no branch to lead a project with. Make a \
                     first commit in it, then use New agent from PR again. Nothing was added.",
                ),
            ),
        ]
    }

    /// The project must lead with a branch the folder really has: the
    /// remote's default only when it exists there, else the branch checked
    /// out, else `main` when that exists, else nothing is added. A folder
    /// with no commits has no branch to lead with at all.
    fn check_the_branch_an_added_checkout_leads_with(fixture: &AddFixture) {
        let widget = "github.com/acme/widget";
        let cases = added_checkout_leading_branches(widget);
        for (name, shape, reaches_remote, outcome) in cases {
            let (mut engine, _engine_dir) = test_engine();
            let folder = checkout_of_widget(&fixture.root, name, &fixture.pr_remote, shape);
            serve_pull_requests(
                &mut engine,
                &fixture.gh,
                if reaches_remote {
                    &fixture.pr_remote
                } else {
                    &fixture.nowhere
                },
            );
            engine
                .apply_wire(pull_request_add_command("acme/widget", &folder, None))
                .unwrap_or_else(|refused| panic!("{name}: {refused}"));
            let chain = drive_clone_chain(&mut engine);
            let warnings: Vec<&str> = chain
                .statuses
                .iter()
                .filter(|s| s.tone == "warning")
                .map(|s| s.message.as_str())
                .collect();
            match outcome {
                Ok((current, leading, warning)) => {
                    let project = engine
                        .projects
                        .iter()
                        .find(|p| Path::new(&p.path) == folder)
                        .unwrap_or_else(|| panic!("{name}: not added: {:?}", chain.statuses));
                    assert_eq!(project.current_branch, current, "{name}");
                    assert_eq!(project.leading_branch.as_deref(), Some(leading), "{name}");
                    assert_eq!(
                        warnings,
                        warning.iter().map(String::as_str).collect::<Vec<_>>()
                    );
                }
                Err(ending) => {
                    let ended = self::finals(&chain);
                    assert_eq!(ended.len(), 1, "{name}: {ended:?}");
                    assert_eq!(ended[0].tone, "error", "{name}");
                    assert!(
                        ended[0].message.starts_with(&folder.display().to_string())
                            && ended[0].message.ends_with(ending),
                        "{name}: {}",
                        ended[0].message
                    );
                    assert!(engine.projects.is_empty(), "{name}");
                    assert!(
                        !engine.is_in_flight(&InFlightKey::CloneRepository(widget.to_string())),
                        "{name}: the repository stayed held"
                    );
                }
            }
            assert_eq!(
                std::fs::read_to_string(folder.join("notes.txt")).unwrap(),
                "mine",
                "{name}"
            );
        }
    }

    /// An agent that cannot start after the clone and the add: the one
    /// final says the clone is on disk, the project was added, and why the
    /// agent is missing.
    fn check_a_stuck_agent_after_a_clone(engine: &mut Engine, tmp: &Path, remote: &Path) {
        let provider = engine.config.default_provider();
        engine
            .config
            .providers
            .commands
            .get_mut(provider.as_str())
            .expect("the default provider is configured")
            .command = "no-such-provider".to_string();
        let broken = std::fs::canonicalize(tmp).unwrap().join("broken");
        engine
            .apply_wire(clone_command(remote, &broken, "stuck-agent"))
            .expect("dispatch the clone");
        let chain = drive_clone_chain(engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0].tone, "error", "{}", ended[0].message);
        for needle in ["Cloned", "added project \"broken\"", "\"stuck-agent\""] {
            assert!(ended[0].message.contains(needle), "{}", ended[0].message);
        }
        assert!(engine.projects.iter().any(|p| Path::new(&p.path) == broken));
    }

    #[test]
    fn seed_warning_survives_a_commit_failure() {
        // Catches the double-failure swallow: when the seed failed AND the
        // commit failed, the error's recovery advice routes the user through
        // the commit-only rung (which never seeds), so the seed warning must
        // still surface as its own persistent warning alongside the error
        // final; dropping it recreates the silent-seedless outcome it exists
        // to prevent.
        let (mut engine, _tmp) = test_engine();
        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::InitialCommitCreated {
                add: crate::worker::InitialCommitAdd {
                    path: "/adopted".to_string(),
                    name: "Adopted".to_string(),
                    branch: String::new(),
                    leading_branch: String::new(),
                    initialized_repo: true,
                    seeded_gitignore: false,
                    seed_warning: Some("seed failed".to_string()),
                },
                result: Err("no identity".to_string().into()),
                status_op_id: None,
            });
        let statuses = wire_statuses_from_reaction(&reaction);
        assert!(
            statuses
                .iter()
                .any(|s| s.tone == "warning" && s.message == "seed failed"),
            "the seed warning must survive the commit failure, got {statuses:?}"
        );
        assert!(
            statuses
                .iter()
                .any(|s| s.tone == "error" && s.message.contains("no identity")),
            "the error final must still be emitted, got {statuses:?}"
        );
    }

    /// The names in a status's parts, in order.
    fn chipped_names(status: &WireStatus) -> Vec<&str> {
        status
            .segments
            .iter()
            .flatten()
            .filter_map(|segment| match segment {
                ProseSegment::Name { name, .. } => Some(name.as_str()),
                ProseSegment::Text(_) => None,
            })
            .collect()
    }

    #[test]
    fn the_add_after_checkout_success_chips_the_branch_and_the_project() {
        let (mut engine, _tmp) = test_engine();
        let statuses =
            engine.drive_add_project_followup(&EventReaction::AddProjectAfterBranchCheckout {
                path: "/checked".to_string(),
                name: "Checked".to_string(),
                target_branch: "develop".to_string(),
                leading_branch: "develop".to_string(),
                status_op_id: None,
            });
        let info = statuses.iter().find(|s| s.tone == "info").expect("info");
        assert_eq!(
            info.message,
            "Checked out \"develop\" and added project \"Checked\" to the workspace."
        );
        assert_eq!(chipped_names(info), ["develop", "Checked"]);
    }

    #[test]
    fn the_add_project_busy_texts_chip_the_path() {
        let plain = crate::test_scratch::ScratchDir::new();
        let path = plain.path().to_string_lossy().into_owned();
        let (mut engine, _tmp) = test_engine();
        let busy = engine
            .apply_wire(WireCommand::AddProjectInitRepo {
                path: path.clone(),
                name: "Adopted".to_string(),
                checked: None,
            })
            .expect("dispatch init-repo add")
            .status
            .expect("a keyed busy status");
        assert_eq!(chipped_names(&busy).len(), 1, "{busy:?}");
        assert!(
            busy.message
                .starts_with("Initializing a git repository in /")
        );
        let _ = drive_add_project_chain(&mut engine);

        let repo = init_unborn_repo_dir();
        let busy = engine
            .apply_wire(WireCommand::AddProjectCreateInitialCommit {
                path: repo.path().to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("dispatch initial-commit add")
            .status
            .expect("a keyed busy status");
        assert_eq!(chipped_names(&busy).len(), 1, "{busy:?}");
        assert!(busy.message.starts_with("Creating an initial commit in /"));
        let _ = drive_add_project_chain(&mut engine);
    }

    #[test]
    fn drive_add_project_followup_narrates_init_and_seed_and_surfaces_the_warning() {
        // Catches a misleading toast and a swallowed warning: the success
        // message must claim the init and seed only when flagged, and a
        // seed_warning must ride alongside as its own warning status.
        let (mut engine, _tmp) = test_engine();
        let reaction = |initialized: bool, seeded: bool, warning: Option<String>| {
            EventReaction::AddProjectAfterInitialCommit {
                path: "/adopted".to_string(),
                name: "Adopted".to_string(),
                branch: "main".to_string(),
                leading_branch: "main".to_string(),
                initialized_repo: initialized,
                seeded_gitignore: seeded,
                seed_warning: warning,
                status_op_id: None,
            }
        };

        let statuses = engine.drive_add_project_followup(&reaction(true, true, None));
        let info = statuses.iter().find(|s| s.tone == "info").expect("info");
        assert!(info.message.contains("Initialized a git repository"));
        assert!(info.message.contains("seeded a starter .gitignore"));

        // Same path is now registered; use fresh paths for the other rungs.
        engine.projects.clear();
        let statuses = engine.drive_add_project_followup(&reaction(true, false, None));
        let info = statuses.iter().find(|s| s.tone == "info").expect("info");
        assert!(info.message.contains("Initialized a git repository"));
        assert!(
            !info.message.contains("seeded"),
            "no seed clause when nothing was seeded, got: {}",
            info.message
        );

        engine.projects.clear();
        let statuses = engine.drive_add_project_followup(&reaction(false, false, None));
        let info = statuses.iter().find(|s| s.tone == "info").expect("info");
        assert!(
            !info.message.contains("Initialized"),
            "the commit-only flow keeps its existing message, got: {}",
            info.message
        );

        engine.projects.clear();
        let statuses =
            engine.drive_add_project_followup(&reaction(true, false, Some("seed failed".into())));
        assert!(
            statuses
                .iter()
                .any(|s| s.tone == "warning" && s.message == "seed failed"),
            "the seed warning must be emitted as its own warning status, got: {statuses:?}"
        );
    }

    #[test]
    fn persist_project_add_is_idempotent_on_path() {
        // The single commit chokepoint must not create a duplicate Project when
        // two adds for the same path race past the request-time validation (e.g.
        // the initial-commit born-race registering while a sibling worker's
        // followup is still in flight).
        let (mut engine, _tmp) = test_engine();
        let add = |id: &str| Command::PersistProject {
            action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                project: Box::new(sample_project(id, "/same/path")),
                status_message: "added".to_string().into(),
            }),
            status_op_id: None,
        };
        engine.apply(add("id-a")).expect("first add");
        let second = engine.apply(add("id-b")).expect("second add (same path)");
        assert_eq!(
            engine.projects.len(),
            1,
            "a second add for the same path must not create a duplicate"
        );
        assert_eq!(engine.projects[0].id, "id-a", "the first registration wins");
        // The dedup surfaces an honest message (already registered), not a
        // fabricated "added" narrative.
        let message = added_status_message(&second).expect("Added outcome");
        assert!(
            message.contains("already in the workspace"),
            "dedup must report the truth, got: {message}"
        );
    }

    #[test]
    fn finish_web_project_add_surfaces_the_dedup_message_not_the_callers_narrative() {
        // The full web followup path: when a race means the path is already
        // registered, the status must carry the engine's honest "already in the
        // workspace" text, not the losing caller's fabricated success narrative.
        let (mut engine, _tmp) = test_engine();
        engine.operations.open(
            "op-add",
            crate::operations::OperationKind::ProjectAdd,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        engine
            .apply(Command::PersistProject {
                action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                    project: Box::new(sample_project("winner", "/p")),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("pre-register the winner");

        let statuses = engine.finish_web_project_add(WebProjectAdd {
            path: "/p",
            display_name: "Loser".to_string(),
            current_branch: "main",
            leading_branch: "main",
            status_message:
                "Created an initial commit and added project \"Loser\" to the workspace."
                    .to_string()
                    .into(),
            add_failed_prefix: "Created the initial commit but couldn't add the project",
            status_op_id: &Some("op-add".to_string()),
        });

        assert_eq!(engine.projects.len(), 1, "no duplicate project");
        assert_eq!(
            engine
                .operations
                .view("op-add", std::time::Instant::now())
                .unwrap()
                .created,
            Vec::<String>::new(),
            "an add that found the project already there created nothing"
        );
        let msg = &statuses.last().expect("a status").message;
        assert!(
            msg.contains("already in the workspace"),
            "must surface the honest engine message, got: {msg}"
        );
        assert!(
            !msg.contains("Loser"),
            "must not echo the losing caller's narrative, got: {msg}"
        );
    }

    #[test]
    fn create_initial_commit_born_race_during_reload_defers_without_fabricating_success() {
        // During a config-reload barrier, PersistProject is deferred (reaction is
        // `Nothing`). The born fast-path must NOT fabricate a "Project added"
        // success: it returns no status, matching the plain AddProject handler.
        let repo = init_unborn_repo_dir();
        run_in_repo(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "init"],
        );
        let (mut engine, _tmp) = test_engine();
        engine.reloading = true;

        let outcome = engine
            .apply_wire(WireCommand::AddProjectCreateInitialCommit {
                path: repo.path().to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("dispatch");
        assert!(
            outcome.status.is_none(),
            "a deferred add must not fabricate a success status"
        );
        assert!(
            engine.projects.is_empty(),
            "a deferred add must not register the project yet"
        );
    }

    /// A project add whose config write is still running has added the project:
    /// it ends as the success it is under the op's key, the op's record lists
    /// the project it created, and the write's own progress status is kept
    /// beside it instead of being dropped.
    #[test]
    fn finish_web_project_add_keeps_the_success_and_the_still_writing_status() {
        let (mut engine, _tmp) = test_engine();
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let held = crate::config_write::ConfigFileLock::acquire(&engine.paths.config_path)
            .expect("hold the config file");
        let op = crate::engine::status_op("Checking out \"main\" before adding the project...")
            .resolve_in_handler(|o: &crate::engine::WebAddProjectOutcome| add_project_final(o));
        let op_id = op.id().to_string();
        engine.open_operation(&op_id, crate::operations::OperationKind::ProjectAdd);
        engine.pending_web_add_project_ops.insert(op_id.clone(), op);
        let status_op_id = Some(op_id.clone());

        let statuses = engine.finish_web_project_add(WebProjectAdd {
            path: "/p",
            display_name: "Demo".to_string(),
            current_branch: "main",
            leading_branch: "main",
            status_message: "Checked out \"main\" and added project \"Demo\" to the workspace."
                .to_string()
                .into(),
            add_failed_prefix: "Checked out \"main\" but couldn't add the project",
            status_op_id: &status_op_id,
        });
        drop(held);

        assert_eq!(engine.projects.len(), 1, "the project is added");
        let final_status = statuses.last().expect("a final status");
        assert_eq!(final_status.tone, "info", "{statuses:?}");
        assert_eq!(
            final_status.key.as_deref(),
            Some(op_id.as_str()),
            "the success must be the op's own final: {statuses:?}"
        );
        assert!(
            final_status.message.contains("added project"),
            "{statuses:?}"
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.created,
            vec![engine.projects[0].id.clone()],
            "the record must list the project the add created"
        );
        assert!(
            statuses
                .iter()
                .any(|s| s.tone == "busy" && s.message.contains("still writing")),
            "the write's own progress status must be kept: {statuses:?}"
        );
    }

    /// Open a reload barrier and put off behind it a web project add of `/p`
    /// that the connection `scope` asked for; answers the add's op id once
    /// nothing has been settled or registered.
    fn defer_a_web_project_add(
        engine: &mut Engine,
        scope: crate::statusline::StatusScope,
    ) -> String {
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("a reload");
        assert!(engine.reloading, "the reload barrier is open");
        let op = crate::engine::status_op("Checking out \"main\" before adding the project...")
            .resolve_in_handler(|o: &crate::engine::WebAddProjectOutcome| add_project_final(o))
            .with_scope(scope);
        let op_id = op.id().to_string();
        engine.open_operation(&op_id, crate::operations::OperationKind::ProjectAdd);
        engine.pending_web_add_project_ops.insert(op_id.clone(), op);
        let status_op_id = Some(op_id.clone());

        let statuses = engine.finish_web_project_add(WebProjectAdd {
            path: "/p",
            display_name: "Demo".to_string(),
            current_branch: "main",
            leading_branch: "main",
            status_message: "Checked out \"main\" and added project \"Demo\" to the workspace."
                .to_string()
                .into(),
            add_failed_prefix: "Checked out \"main\" but couldn't add the project",
            status_op_id: &status_op_id,
        });
        assert!(
            statuses.is_empty(),
            "a deferred add settles nothing while it waits: {statuses:?}"
        );
        assert!(
            engine.projects.is_empty(),
            "a deferred add registers nothing yet"
        );
        op_id
    }

    /// Let the reload end and drain what it put off; answers what the drain said.
    /// Other workers' events that arrive first are queued again, unprocessed,
    /// after the drain.
    fn drain_the_reload(engine: &mut Engine) -> Vec<WireStatus> {
        let mut set_aside = Vec::new();
        let reload = loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("the reload's event; set aside: {set_aside:?}"));
            if matches!(event, crate::worker::WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
            set_aside.push(event);
        };
        let drained = wire_statuses_from_reaction(&engine.process_worker_event(reload));
        for event in set_aside {
            engine.worker_tx.send(event).unwrap();
        }
        drained
    }

    /// The one status `drained` says under `op_id`.
    fn the_final_under<'a>(drained: &'a [WireStatus], op_id: &str) -> &'a WireStatus {
        let finals: Vec<&WireStatus> = drained
            .iter()
            .filter(|status| status.key.as_deref() == Some(op_id))
            .collect();
        assert_eq!(
            finals.len(),
            1,
            "the op ends once, under its own key: {drained:?}"
        );
        finals[0]
    }

    /// A deferred web add that fails when the drain runs it, because its config
    /// write is rolled back or its folder is being removed, ends once as that
    /// failure under the op's own key, so the browser's busy is replaced.
    #[test]
    fn a_web_project_add_deferred_by_a_reload_that_fails_on_the_drain_ends_as_that_failure() {
        for (why, needle) in [
            ("rolled back", "was rolled back"),
            ("removed", "add a project there"),
        ] {
            let (mut engine, _tmp) = test_engine();
            let op_id = defer_a_web_project_add(&mut engine, crate::statusline::StatusScope::All);
            let _removal = (why == "removed").then(|| engine.worktree_ops().announce_removal("/p"));
            if why == "rolled back" {
                engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
            }

            let drained = drain_the_reload(&mut engine);

            assert!(engine.projects.is_empty(), "{why}: {drained:?}");
            let ending = the_final_under(&drained, &op_id);
            assert_eq!(ending.tone, "error", "{why}: {drained:?}");
            assert!(ending.message.contains(needle), "{why}: {drained:?}");
            assert!(
                !drained
                    .iter()
                    .any(|status| status.key.is_none() && status.tone == "error"),
                "{why}: the failure is said once, under the op's key: {drained:?}"
            );
            let record = engine
                .operations
                .view(&op_id, std::time::Instant::now())
                .expect("the op's record");
            assert_eq!(
                record.state,
                crate::operations::OperationState::Failed,
                "{why}: {record:?}"
            );
        }
    }

    /// A plain add a client asked for under an operation, put off by a reload
    /// and failing when the drain runs it, ends once as that failure under the
    /// operation's own key, so the client's busy is replaced, with no unkeyed
    /// copy of the error beside it.
    #[test]
    fn a_followed_project_add_deferred_by_a_reload_that_fails_on_the_drain_ends_under_its_key() {
        for (why, needle) in [
            ("rolled back", "was rolled back"),
            ("removed", "add a project there"),
        ] {
            let repo = init_unborn_repo_dir();
            run_in_repo(
                repo.path(),
                &["commit", "-q", "--allow-empty", "-m", "init"],
            );
            let path = std::fs::canonicalize(repo.path()).unwrap();
            let (mut engine, _tmp) = test_engine();
            engine
                .apply(crate::engine::Command::ReloadConfig)
                .expect("a reload");
            assert!(engine.reloading, "the reload barrier is open");
            let op_id = engine
                .apply_wire_operation(
                    WireCommand::AddProject {
                        path: path.to_string_lossy().into_owned(),
                        name: "Demo".to_string(),
                        checked: None,
                    },
                    crate::operations::OperationKind::ProjectAdd,
                )
                .expect("the add is accepted and deferred")
                .operation_id
                .expect("an operation id");
            let _removal =
                (why == "removed").then(|| engine.worktree_ops().announce_removal(&path));
            if why == "rolled back" {
                engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
            }

            let drained = drain_the_reload(&mut engine);

            assert!(engine.projects.is_empty(), "{why}: {drained:?}");
            let ending = the_final_under(&drained, &op_id);
            assert_eq!(ending.tone, "error", "{why}: {drained:?}");
            assert!(ending.message.contains(needle), "{why}: {drained:?}");
            assert!(
                !drained
                    .iter()
                    .any(|status| status.key.is_none() && status.tone == "error"),
                "{why}: the failure is said once, under the op's key: {drained:?}"
            );
            let record = engine
                .operations
                .view(&op_id, std::time::Instant::now())
                .expect("the op's record");
            assert_eq!(
                record.state,
                crate::operations::OperationState::Failed,
                "{why}: {record:?}"
            );
        }
    }

    /// A project change a client asked for under an operation, put off by a
    /// reload and refused with an error when the drain runs it, ends once as
    /// that error under the operation's own key, with no unkeyed copy.
    #[test]
    fn a_followed_project_change_deferred_by_a_reload_that_errs_on_the_drain_ends_under_its_key() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply(crate::engine::Command::PersistProject {
                action: Box::new(ProjectPersistenceAction::Add {
                    project: Box::new(crate::engine::test_support::sample_project("p1", "/tmp/p1")),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("register the project");
        engine.config_writer.flush();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("a reload");
        assert!(engine.reloading, "the reload barrier is open");
        let op_id = engine
            .apply_wire_operation(
                WireCommand::ReorderProjects {
                    project_ids: vec!["p1".to_string(), "ghost".to_string()],
                    expected_project_ids: None,
                },
                crate::operations::OperationKind::ProjectMove,
            )
            .expect("the change is accepted and deferred")
            .operation_id
            .expect("an operation id");

        let drained = drain_the_reload(&mut engine);

        let ending = the_final_under(&drained, &op_id);
        assert_eq!(ending.tone, "error", "{drained:?}");
        assert!(
            ending
                .message
                .starts_with("A deferred config change failed after reload: "),
            "{drained:?}"
        );
        assert!(
            !drained
                .iter()
                .any(|status| status.key.is_none() && status.tone == "error"),
            "the error is said once, under the op's key: {drained:?}"
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Failed,
            "{record:?}"
        );
    }

    /// A project removal a client asked for under an operation, put off by a
    /// reload, ends once as its success under the operation's own key, so the
    /// client's busy is replaced rather than left beside a second toast.
    #[test]
    fn a_followed_project_removal_deferred_by_a_reload_ends_under_its_key() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply(crate::engine::Command::PersistProject {
                action: Box::new(ProjectPersistenceAction::Add {
                    project: Box::new(crate::engine::test_support::sample_project("p1", "/tmp/p1")),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("register the project");
        engine.config_writer.flush();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("a reload");
        assert!(engine.reloading, "the reload barrier is open");
        let op_id = engine
            .apply_wire_operation(
                WireCommand::RemoveProject {
                    project_id: "p1".to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("the removal is accepted and deferred")
            .operation_id
            .expect("an operation id");

        let drained = drain_the_reload(&mut engine);

        assert!(engine.projects.is_empty(), "{drained:?}");
        let ending = the_final_under(&drained, &op_id);
        assert_eq!(ending.tone, "info", "{drained:?}");
        assert!(ending.message.contains("Removed project"), "{drained:?}");
        assert!(
            !drained.iter().any(|status| status.key.is_none()
                && status.tone == "info"
                && status.message.contains("Removed project")),
            "the success is said once, under the op's key: {drained:?}"
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Succeeded,
            "{record:?}"
        );
    }

    /// A project delete a client asked for under an operation, put off by a
    /// reload and refused on the drain because the project is already being
    /// deleted, ends once as that warning under the operation's own key.
    #[test]
    fn a_followed_project_delete_deferred_by_a_reload_ends_under_its_key() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply(crate::engine::Command::PersistProject {
                action: Box::new(ProjectPersistenceAction::Add {
                    project: Box::new(crate::engine::test_support::sample_project("p1", "/tmp/p1")),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("register the project");
        engine.config_writer.flush();
        engine
            .sessions
            .push(crate::engine::test_support::sample_session(
                "s1", "p1", "feat",
            ));
        // The first delete starts a cascade whose worktree removal is still
        // running, so the project is being deleted from here on.
        engine
            .apply(crate::engine::Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("the first delete starts");
        assert!(
            engine.project_is_being_deleted("p1"),
            "test premise: the project deletion is still running"
        );
        crate::engine::test_support::finish_mount_check(&mut engine);
        // The removal's worker may finish before the reload's: wait for it and
        // queue its event ahead of the reload, the order the drain must survive.
        let removal = crate::engine::test_support::next_worker_event(
            &engine,
            std::time::Duration::from_secs(5),
        )
        .expect("the worktree removal's event");
        assert!(
            matches!(
                removal,
                crate::worker::WorkerEvent::WorktreeRemoveCompleted { .. }
            ),
            "test premise: the cascade removes the worktree first: {removal:?}"
        );
        engine.worker_tx.send(removal).unwrap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("a reload");
        assert!(engine.reloading, "the reload barrier is open");
        let op_id = engine
            .apply_wire_operation(
                WireCommand::DeleteProject {
                    project_id: "p1".to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("the second delete is accepted and deferred")
            .operation_id
            .expect("an operation id");

        let drained = drain_the_reload(&mut engine);

        let ending = the_final_under(&drained, &op_id);
        assert_eq!(ending.tone, "warning", "{drained:?}");
        assert!(
            ending.message.contains("is already being deleted"),
            "{drained:?}"
        );
        assert!(
            !drained.iter().any(|status| status.key.is_none()
                && status.tone == "warning"
                && status.message.contains("is already being deleted")),
            "the warning is said once, under the op's key: {drained:?}"
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Failed,
            "{record:?}"
        );
    }

    /// A deferred web add whose config save is still being written when the
    /// drain runs it has added the project: it ends once as that success under
    /// the op's key, its record lists the project, and the save's busy is kept.
    #[test]
    fn a_web_project_add_deferred_by_a_reload_and_still_saving_on_the_drain_ends_as_a_success() {
        let (mut engine, _tmp) = test_engine();
        let op_id = defer_a_web_project_add(&mut engine, crate::statusline::StatusScope::All);
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let held = crate::config_write::ConfigFileLock::acquire(&engine.paths.config_path)
            .expect("hold the config file");

        let drained = drain_the_reload(&mut engine);
        drop(held);

        assert_eq!(engine.projects.len(), 1, "{drained:?}");
        let ending = the_final_under(&drained, &op_id);
        assert_eq!(ending.tone, "info", "{drained:?}");
        assert!(ending.message.contains("added project"), "{drained:?}");
        assert!(
            drained
                .iter()
                .any(|s| s.tone == "busy" && s.message.contains("still writing")),
            "the save's own progress status is kept: {drained:?}"
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.created,
            vec![engine.projects[0].id.clone()],
            "the record lists the project the add created"
        );
    }

    /// The ending of a deferred web add goes only to the connection that asked
    /// for it, as an add that was not put off does.
    #[test]
    fn a_web_project_add_deferred_by_a_reload_ends_on_the_connection_that_asked() {
        let (mut engine, _tmp) = test_engine();
        let asker = crate::statusline::StatusScope::Connection("conn-7".to_string());
        let op_id = defer_a_web_project_add(&mut engine, asker.clone());

        let drained = drain_the_reload(&mut engine);

        assert_eq!(engine.projects.len(), 1, "{drained:?}");
        assert_eq!(
            the_final_under(&drained, &op_id).scope,
            asker,
            "{drained:?}"
        );
    }

    /// A reload barrier puts the add off: nothing is settled while it waits,
    /// and the drain that runs the add then ends the op once, under its own
    /// key, as the success it turned out to be, with the project in its record.
    #[test]
    fn a_web_project_add_deferred_by_a_reload_ends_once_after_the_drain() {
        let (mut engine, _tmp) = test_engine();
        let op_id = defer_a_web_project_add(&mut engine, crate::statusline::StatusScope::All);
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Running,
            "the op stays unfinished while it waits"
        );

        let drained = drain_the_reload(&mut engine);

        assert_eq!(
            engine.projects.len(),
            1,
            "the drain ran the add: {drained:?}"
        );
        assert!(
            engine.deferred_commands.is_empty() && engine.deferred_operations.is_empty(),
            "the drain ran everything it put off"
        );
        let ending = the_final_under(&drained, &op_id);
        assert_eq!(ending.tone, "info", "{drained:?}");
        assert!(ending.message.contains("added project"), "{drained:?}");
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the op's record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Succeeded,
            "the op ends as the success it turned out to be: {record:?}"
        );
        assert_eq!(
            record.created,
            vec![engine.projects[0].id.clone()],
            "the record lists the project the add created"
        );
    }

    fn run_in_repo(dir: &std::path::Path, args: &[&str]) {
        assert!(
            crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git")
                .success(),
            "git {args:?} failed"
        );
    }

    #[test]
    fn apply_wire_checkout_default_rejects_an_unborn_repo() {
        let repo = init_unborn_repo_dir();
        let (mut engine, _tmp) = test_engine();
        let res = engine.apply_wire(WireCommand::AddProjectCheckoutDefault {
            path: repo.path().to_string_lossy().into_owned(),
            name: "Demo".to_string(),
            checked: None,
        });
        assert!(
            res.is_err(),
            "checkout-default of a commit-less repo must be rejected, not registered"
        );
        assert_eq!(engine.projects, []);
    }

    #[test]
    fn apply_wire_add_project_checkout_default_switches_then_adds() {
        // Known default ("main") differs from HEAD ("feature/x"): the wire spawns
        // the switch worker (busy status), the switch moves HEAD to main, and the
        // follow-up registers the project, mirroring the TUI's "Check Out & Add".
        let (_origin, _clone, work) = clone_repo_on_feature_branch("main");
        let (mut engine, _tmp) = test_engine();

        let outcome = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: work.to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("add-checkout");
        let busy = outcome.status.expect("busy status");
        assert_eq!(busy.tone, "busy");
        assert!(
            busy.message.contains("Checking out \"main\" in")
                && busy.message.contains("before adding the project"),
            "unexpected busy message: {}",
            busy.message
        );
        let busy_key = busy.key.clone().expect("add busy must be keyed");

        let statuses = drive_add_project_chain(&mut engine);
        let status = statuses.last().expect("final status");
        assert_eq!(status.tone, "info");
        assert!(
            status
                .message
                .contains("Checked out \"main\" and added project \"Demo\" to the workspace."),
            "unexpected message: {}",
            status.message
        );
        // The success final shares the busy's opaque op id, so it replaces the
        // spinner on the same key, and the op is consumed from the registry.
        assert_eq!(
            status.key.as_deref(),
            Some(busy_key.as_str()),
            "the add-project final must reuse the busy's op id"
        );
        assert!(
            !engine.pending_web_add_project_ops.contains_key(&busy_key),
            "the add-project op must be consumed once resolved"
        );
        // HEAD actually moved, and the project landed.
        assert_eq!(current_git_branch(&work), "main");
        assert_eq!(engine.projects.len(), 1);
        assert_eq!(engine.projects[0].name, "Demo");
        assert_eq!(engine.projects[0].current_branch, "main");
    }

    #[test]
    fn drive_add_project_followup_reports_rolled_back_add_as_error() {
        // The add is INLINE, so a config-write failure returns
        // `Ok(EventReaction::Status(error))` (still a Rust `Ok`) after rolling
        // the project back. The follow-up must surface THAT error, not the
        // optimistic "added project" success. A dead writer fails every save.
        let (_origin, _clone, work) = clone_repo_on_feature_branch("main");
        let (mut engine, _tmp) = test_engine();
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();

        // The switch worker still runs (it does not touch config), so the
        // checkout busy status is produced as usual.
        engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: work.to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("add-checkout");

        let statuses = drive_add_project_chain(&mut engine);
        let status = statuses.last().expect("final status");
        assert_eq!(
            status.tone, "error",
            "a rolled-back add must report failure, not success: {status:?}"
        );
        assert!(
            !status
                .message
                .contains("added project \"Demo\" to the workspace"),
            "the optimistic success message leaked on a failed add: {}",
            status.message
        );
        // Pin the specific rollback path: the message must be the config-write
        // rollback text, so a future break that produced an error via a *different*
        // arm (e.g. the apply-level `Err`) can't pass this test by accident.
        assert!(
            status.message.contains("was rolled back"),
            "expected the config-write rollback message, got: {}",
            status.message
        );
        // The inline rollback undid both the in-memory list and the SQLite row,
        // so nothing persisted.
        assert_eq!(engine.projects, []);
        assert_eq!(
            engine.session_store.load_projects().expect("load projects"),
            Vec::<crate::config::ProjectConfig>::new()
        );

        // A clone whose add fails keeps the clone, creates no agent, and says so.
        let tmp = crate::test_scratch::ScratchDir::new();
        let remote = crate::git::test_support::bare_remote_with_commit(tmp.path());
        let dest = std::fs::canonicalize(tmp.path()).unwrap().join("cloned");
        engine
            .apply_wire(clone_command(&remote, &dest, "agent"))
            .expect("dispatch the clone");
        let chain = drive_clone_chain(&mut engine);
        let finals = finals(&chain);
        assert_eq!(finals.len(), 1, "{finals:?}");
        assert_eq!(finals[0].tone, "warning");
        for needle in [
            "couldn't add it as a project",
            "was rolled back",
            "still there",
        ] {
            assert!(finals[0].message.contains(needle), "{}", finals[0].message);
        }
        assert!(dest.join(".git").exists(), "the clone was not kept");
        assert_eq!(engine.projects, []);
        assert!(engine.sessions.is_empty());
    }

    #[test]
    fn each_clone_check_refuses_with_its_own_sentence_before_git_runs() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let fixture = refusal_fixture(&root);
        for case in plain_clone_refusals(&fixture)
            .into_iter()
            .chain(pull_request_clone_refusals(&fixture))
            .chain(pull_request_add_refusals(&fixture))
            .chain(unagreed_review_copy_refusals(&fixture))
        {
            check_a_refused_clone(&fixture, case);
        }
        check_a_second_pull_request_clone_is_refused(&fixture);
        check_a_pull_request_clone_needs_github(&fixture);
    }

    /// The folders, remote and stand-in `gh` the clone refusals are judged
    /// against: a project that is already a checkout of acme/matched, and a
    /// `gh` that finds a pull request in every repository but acme/gone, whose
    /// pull request names a branch no agent can be called in acme/odd.
    struct RefusalFixture {
        root: PathBuf,
        remote: PathBuf,
        url: String,
        dest: PathBuf,
        full: PathBuf,
        linked: PathBuf,
        project: PathBuf,
        spelled: PathBuf,
        checkout: PathBuf,
        gh: PathBuf,
        pr_dest: PathBuf,
    }

    /// The [`RefusalFixture`] made in `root`.
    fn refusal_fixture(root: &Path) -> RefusalFixture {
        let remote = crate::git::test_support::bare_remote_with_commit(root);
        let dest = root.join("dest");
        let full = root.join("full");
        std::fs::create_dir(&full).unwrap();
        std::fs::write(full.join("left-behind"), "x").unwrap();
        let linked = root.join("linked");
        std::fs::create_dir(root.join("empty")).unwrap();
        std::os::unix::fs::symlink(root.join("empty"), &linked).unwrap();
        let project = root.join("project");
        let spelled = root.join("spelled");
        std::fs::create_dir(&spelled).unwrap();
        std::fs::write(spelled.join("README"), "x").unwrap();
        std::os::unix::fs::symlink(root, root.join("alias")).unwrap();
        let url = remote.to_string_lossy().into_owned();
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/acme/matched.git",
            ],
        ] {
            let out = crate::git::test_support::git_command()
                .arg("-C")
                .arg(&checkout)
                .args(&args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }
        let gh = crate::gh::probe_test_support::stand_in_gh(
            root,
            &format!(
                "case \"$*\" in\n  \"repo view\"*) {} ;;\n  \
                 *acme/gone*) echo 'no pull requests found' >&2; exit 1 ;;\n  \
                 *acme/odd*) {} ;;\n  *) {} ;;\nesac",
                gh_prints(r#"{"defaultBranchRef":{"name":"feature"}}"#),
                gh_prints(&pull_request_json("not a name")),
                gh_prints(&pull_request_json("feature")),
            ),
        );
        let pr_dest = root.join("pr-dest");
        RefusalFixture {
            root: root.to_path_buf(),
            remote,
            url,
            dest,
            full,
            linked,
            project,
            spelled,
            checkout,
            gh,
            pr_dest,
        }
    }

    /// A plain clone of `url` into `path` for the agent `name`.
    fn clone_request(url: &str, path: &Path, name: Option<&str>) -> WireCommand {
        WireCommand::CloneProject {
            url: url.to_string(),
            path: path.to_string_lossy().into_owned(),
            agent_name: name.map(str::to_string),
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: crate::clone_project::UpfrontReviewCopy::default(),
        }
    }

    /// The plain clones refused before git runs: (what, request, destination it
    /// must leave without a clone, words the refusal carries).
    fn plain_clone_refusals(
        fixture: &RefusalFixture,
    ) -> Vec<(&'static str, WireCommand, &Path, &'static [&'static str])> {
        let RefusalFixture {
            root,
            url,
            dest,
            full,
            linked,
            project,
            spelled,
            ..
        } = fixture;
        vec![
            (
                "an empty address",
                clone_request("  ", dest, Some("a")),
                dest,
                &["address"],
            ),
            (
                "an agent name git will not take",
                clone_request(url, dest, Some("not a name")),
                dest,
                &["Invalid agent name", "not a name"],
            ),
            (
                "a name only git's branch form refuses",
                clone_request(url, dest, Some("HEAD")),
                dest,
                &["Invalid agent name", "HEAD"],
            ),
            (
                "a relative destination",
                clone_request(url, Path::new("relative/dest"), Some("a")),
                dest,
                &["isn't an absolute path"],
            ),
            (
                "a destination whose parent is missing",
                clone_request(url, &root.join("missing/dest"), Some("a")),
                dest,
                &["doesn't exist"],
            ),
            (
                "a destination that is not an empty folder",
                clone_request(url, full, Some("a")),
                full,
                &["isn't an empty folder", "interrupted"],
            ),
            (
                "a destination that is a symbolic link",
                clone_request(url, linked, Some("a")),
                linked,
                &["symbolic link"],
            ),
            (
                "a destination that is already a project",
                clone_request(url, project, Some("a")),
                project,
                &["already a project"],
            ),
            (
                "a destination that is a project saved under another spelling",
                clone_request(url, spelled, Some("a")),
                spelled,
                &["already a project"],
            ),
        ]
    }

    /// The pull request clones refused before git runs, as
    /// [`plain_clone_refusals`] lists them.
    fn pull_request_clone_refusals(
        fixture: &RefusalFixture,
    ) -> Vec<(&'static str, WireCommand, &Path, &'static [&'static str])> {
        let pr_dest = &fixture.pr_dest;
        vec![
            (
                "a pull request gh cannot find",
                pull_request_clone_command("acme/gone", pr_dest, None),
                pr_dest,
                &["no pull requests found", "Nothing was cloned"],
            ),
            (
                "a head branch that is no agent name, with no name typed",
                pull_request_clone_command("acme/odd", pr_dest, None),
                pr_dest,
                &[
                    "not a name",
                    "not a usable agent name",
                    "Nothing was cloned",
                ],
            ),
            (
                "a project that became a checkout of the repository",
                pull_request_clone_command("acme/matched", pr_dest, None),
                pr_dest,
                &[
                    "p3-name",
                    "is already a checkout of",
                    "github.com/acme/matched",
                    "did not clone it again",
                ],
            ),
        ]
    }

    /// The adds of a checkout for a pull request refused before git runs, as
    /// [`plain_clone_refusals`] lists them.
    fn pull_request_add_refusals(
        fixture: &RefusalFixture,
    ) -> Vec<(&'static str, WireCommand, &Path, &'static [&'static str])> {
        let RefusalFixture {
            url, dest, full, ..
        } = fixture;
        vec![
            (
                "an add with no pull request",
                WireCommand::CloneProject {
                    url: url.clone(),
                    path: dest.to_string_lossy().into_owned(),
                    agent_name: Some("a".to_string()),
                    random_name: false,
                    pull_request: None,
                    add_existing: true,
                    review_copy: crate::clone_project::UpfrontReviewCopy::default(),
                },
                dest,
                &["add_existing needs a pull request."],
            ),
            (
                "an add of a pull request gh cannot find",
                pull_request_add_command("acme/gone", full, None),
                full,
                &["no pull requests found", "Nothing was added"],
            ),
            (
                "an add of a project that became a checkout of the repository",
                pull_request_add_command("acme/matched", full, None),
                full,
                &[
                    "p3-name",
                    "is already a checkout of",
                    "did not add it again",
                ],
            ),
            (
                "an add of a folder that holds something else",
                pull_request_add_command("acme/widget", full, None),
                full,
                &[
                    "already holds something that isn't a checkout of github.com/acme/widget",
                    "Nothing was added",
                ],
            ),
        ]
    }

    /// The pull request clones refused before git runs for a review copy
    /// nobody agreed to, as [`plain_clone_refusals`] lists them.
    fn unagreed_review_copy_refusals(
        fixture: &RefusalFixture,
    ) -> Vec<(&'static str, WireCommand, &Path, &'static [&'static str])> {
        let pr_dest = &fixture.pr_dest;
        vec![
            // The branch the clone would check out in the project folder is
            // the pull request's own, so the agent needs a copy: refused before
            // anything is cloned unless the agreement was for that reason.
            (
                "a clone that needs a review copy nobody agreed to",
                pull_request_clone_command("acme/widget", pr_dest, None),
                pr_dest,
                &[
                    "Branch \"feature\" will be checked out in the project folder dux clones into.",
                    "pushes from this agent would land on \"feature-review\"",
                    "tick Create a review copy and press Clone and create again.",
                    "Nothing was cloned.",
                ],
            ),
            // A name spelled like a review copy of the branch is a copy all
            // the same, and only an agreement for that reason covers it.
            (
                "a clone named like a review copy of the pull request's branch",
                pull_request_clone_command("acme/widget", pr_dest, Some("feature-review-2")),
                pr_dest,
                &[
                    "The name \"feature-review-2\" is a review copy of branch \"feature\".",
                    "Nothing was cloned.",
                ],
            ),
            (
                "a clone that needs a review copy, agreed to for another copy name",
                agreeing_to_a_copy_for(
                    pull_request_clone_command("acme/widget", pr_dest, None),
                    "busy",
                    Some("elsewhere-review"),
                ),
                pr_dest,
                &["on \"feature-review\"", "Nothing was cloned."],
            ),
            (
                "a clone that needs a review copy, agreed to for another reason",
                agreeing_to_a_copy_for(
                    pull_request_clone_command("acme/widget", pr_dest, None),
                    "diverged",
                    None,
                ),
                pr_dest,
                &[
                    "will be checked out in the project folder",
                    "Nothing was cloned.",
                ],
            ),
        ]
    }

    /// One refused clone: it is refused with its words, before git runs and
    /// before any folder appears.
    fn check_a_refused_clone(fixture: &RefusalFixture, case: (&str, WireCommand, &Path, &[&str])) {
        let (what, command, untouched, needles) = case;
        let existed = untouched.exists();
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, &fixture.gh, &fixture.remote);
        engine
            .projects
            .push(crate::engine::test_support::sample_project(
                "p3",
                &fixture.checkout.to_string_lossy(),
            ));
        engine
            .projects
            .push(crate::engine::test_support::sample_project(
                "p1",
                &fixture.project.to_string_lossy(),
            ));
        engine
            .projects
            .push(crate::engine::test_support::sample_project(
                "p2",
                &fixture.root.join("alias/spelled").to_string_lossy(),
            ));
        // Looked at as every start does, which is where their links are learned.
        for project in &engine.projects {
            let _ = crate::folder_wait::place_now(Path::new(&project.path));
        }
        // Refused at once, or by the worker before it runs git.
        let mut asked = None;
        let sentence = if let Err(refused) = engine.apply_wire(command) {
            refused.to_string()
        } else {
            let chain = drive_clone_chain(&mut engine);
            let finals = finals(&chain);
            assert_eq!(finals.len(), 1, "{what}: {finals:?}");
            assert_eq!(finals[0].tone, "error", "{what}");
            asked = finals[0].ask.clone();
            finals[0].message.clone()
        };
        for needle in needles {
            assert!(sentence.contains(needle), "{what}: {sentence}");
        }
        // A review copy nobody agreed to puts its question to the surface,
        // which has no project to name yet.
        let question = match what {
            "a clone that needs a review copy nobody agreed to"
            | "a clone that needs a review copy, agreed to for another copy name"
            | "a clone that needs a review copy, agreed to for another reason" => {
                Some("busy:feature-review")
            }
            "a clone named like a review copy of the pull request's branch" => {
                Some("typed:feature-review-2")
            }
            _ => None,
        };
        match (question, asked) {
            (Some(warned), Some(crate::status_text::StatusAsk::ReviewCopy(ask))) => {
                assert_eq!(ask.warned, warned, "{what}");
                assert_eq!(ask.project_id, None, "{what}");
                assert_eq!(
                    ask.pull_request.map(|t| (t.owner_repo, t.number)),
                    Some(("acme/widget".to_string(), 7)),
                    "{what}"
                );
            }
            (None, None) => {}
            (question, asked) => panic!("{what}: wanted {question:?}, got {asked:?}"),
        }
        assert!(!untouched.join(".git").exists(), "{what}: git ran");
        assert_eq!(untouched.exists(), existed, "{what}: a folder appeared");
        assert_eq!(engine.projects.len(), 3, "{what}");
        assert!(engine.clones.pending.is_empty(), "{what}");
    }

    /// A second pull request clone of the repository while one runs is
    /// refused at once, and leaves the first one's keys alone.
    fn check_a_second_pull_request_clone_is_refused(fixture: &RefusalFixture) {
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, &fixture.gh, &fixture.remote);
        let first = fixture.root.join("first");
        let second = fixture.root.join("second");
        engine
            .apply_wire(pull_request_clone_command("acme/widget", &first, None))
            .expect("the first clone is accepted");
        let refused = engine
            .apply_wire(pull_request_clone_command("Acme/Widget", &second, None))
            .expect_err("a second clone of the repository is refused")
            .to_string();
        for needle in [
            "already cloning",
            "github.com/acme/widget",
            "for a new agent",
            "New agent from PR",
        ] {
            assert!(refused.contains(needle), "{refused}");
        }
        assert!(!second.exists());
        assert!(engine.is_in_flight(&InFlightKey::Clone(first.clone())));
        assert!(engine.is_in_flight(&InFlightKey::CloneRepository(
            "github.com/acme/widget".to_string()
        )));
        assert!(!engine.is_in_flight(&InFlightKey::Clone(second)));
        drive_clone_chain(&mut engine);
    }

    /// A pull request clone needs GitHub integration and a host gh is signed
    /// in to; an ordinary clone needs neither.
    fn check_a_pull_request_clone_needs_github(fixture: &RefusalFixture) {
        let first = fixture.root.join("first");
        let (mut engine, _engine_dir) = test_engine();
        let refused = engine
            .apply_wire(pull_request_clone_command("acme/widget", &first, None))
            .expect_err("integration is off")
            .to_string();
        assert!(refused.contains("requires GitHub integration"), "{refused}");
        serve_pull_requests(&mut engine, &fixture.gh, &fixture.remote);
        engine.set_github_host_policy(crate::gh::GithubHostPolicy::DenyAll);
        let refused = engine
            .apply_wire(pull_request_clone_command("acme/widget", &first, None))
            .expect_err("gh is signed in to no host")
            .to_string();
        assert!(refused.contains("not signed in to github.com"), "{refused}");
        assert!(!engine.is_in_flight(&InFlightKey::Clone(first)));
    }

    #[test]
    fn a_clone_that_stops_short_of_a_project_adds_none() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let empty = crate::git::test_support::empty_bare_remote(&root);
        let broken_root = root.join("broken");
        std::fs::create_dir(&broken_root).unwrap();
        let broken = crate::git::test_support::bare_remote_with_missing_head(&broken_root);
        // (what, remote, whether the clone stays, tone, words the final carries)
        let cases: Vec<(&str, PathBuf, bool, &str, &[&str])> = vec![
            (
                "an address that does not exist",
                root.join("nothing-here.git"),
                false,
                "error",
                &["Couldn't clone", "Nothing was added"],
            ),
            (
                "an empty remote",
                empty,
                true,
                "warning",
                &["no commits yet", "still there", "Add project"],
            ),
            (
                "a remote whose default branch is broken",
                broken,
                true,
                "warning",
                &[
                    "default branch could not be checked out",
                    "still there",
                    "Add project",
                ],
            ),
        ];
        for (index, (what, remote, kept, tone, needles)) in cases.into_iter().enumerate() {
            let (mut engine, _engine_dir) = test_engine();
            let dest = root.join(format!("dest-{index}"));
            engine
                .apply_wire(clone_command(&remote, &dest, "agent"))
                .expect("dispatch the clone");
            assert_eq!(
                engine.worktree_ops().holders(&dest),
                vec![crate::worktree_ops::WorktreeOpKind::CloneRepository],
                "{what}: the clone does not hold its destination"
            );
            let chain = drive_clone_chain(&mut engine);
            assert!(
                engine.worktree_ops().holders(&dest).is_empty(),
                "{what}: the clone still holds its destination"
            );
            let finals = finals(&chain);
            assert_eq!(finals.len(), 1, "{what}: {finals:?}");
            assert_eq!(finals[0].tone, tone, "{what}: {}", finals[0].message);
            for needle in needles {
                assert!(
                    finals[0].message.contains(needle),
                    "{what}: {}",
                    finals[0].message
                );
            }
            assert_eq!(dest.join(".git").exists(), kept, "{what}");
            if !kept {
                assert!(!dest.exists(), "{what}: a folder was left behind");
            }
            assert!(engine.projects.is_empty(), "{what}");
            assert!(engine.sessions.is_empty(), "{what}");
        }

        check_a_panicked_clone_frees_its_destination(&root);
        check_an_ssh_clone_says_how_to_reach_the_host(&root);
    }

    /// A worker that panicked sends the failure its guard builds; that frees
    /// the destination the same way.
    fn check_a_panicked_clone_frees_its_destination(root: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        let dest = root.join("dest-panicked");
        let key = InFlightKey::Clone(dest.clone());
        assert!(engine.mark_in_flight(key.clone()));
        engine
            .hold_path_for_in_flight(
                &key,
                &dest,
                crate::worktree_ops::WorktreeOpKind::CloneRepository,
            )
            .unwrap();
        engine.process_worker_event(WorkerEvent::RepositoryCloned {
            status_op_id: None,
            path: dest.clone(),
            agent_name: "agent".to_string(),
            repository_key: None,
            mode: crate::clone_project::CloneMode::Clone,
            result: Err(crate::clone_project::CloneOutcome::Failed(
                "the worker stopped".into(),
            )),
        });
        assert_eq!(
            engine.worktree_ops().holders(&dest),
            Vec::<crate::worktree_ops::WorktreeOpKind>::new()
        );
        assert!(!engine.is_in_flight(&key));
    }

    /// A pull request clone over ssh that git cannot finish also says how
    /// to make the first contact with the host from a terminal.
    fn check_an_ssh_clone_says_how_to_reach_the_host(root: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        let gh = crate::gh::probe_test_support::stand_in_gh(
            root,
            &gh_prints(&pull_request_json("feature")),
        );
        serve_pull_requests(&mut engine, &gh, &root.join("nothing-here.git"));
        engine.clones.git_env[2].1 = "git@github.com:acme/widget.git".to_string();
        engine.set_github_git_protocols(
            [("github.com".to_string(), crate::gh::GitProtocol::Ssh)].into(),
        );
        let dest = root.join("dest-ssh");
        engine
            .apply_wire(pull_request_clone_command("acme/widget", &dest, None))
            .expect("dispatch the pull request clone");
        let chain = drive_clone_chain(&mut engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        for needle in [
            "Couldn't clone git@github.com:acme/widget.git",
            "first time this machine talks to github.com over SSH",
            "(ssh -T git@github.com)",
        ] {
            assert!(ended[0].message.contains(needle), "{}", ended[0].message);
        }
        assert!(!dest.exists());
    }

    /// A clone whose project add is still writing its config save has added
    /// the project: the clone keeps the project, instead of ending as a failure
    /// saying the add did not say why, and the save's busy reaches the surfaces,
    /// whether the clone hands its agent to a create or finds the name taken.
    #[test]
    fn a_clone_added_while_its_config_save_is_still_writing_keeps_the_project() {
        for agent in ["agent", "main"] {
            a_clone_added_while_its_config_save_is_still_writing(agent);
        }
    }

    fn a_clone_added_while_its_config_save_is_still_writing(agent: &str) {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let remote = crate::git::test_support::bare_remote_with_commit(&root);
        let (mut engine, _engine_dir) = test_engine();
        engine
            .config_writer
            .set_eager_wait(std::time::Duration::from_millis(50));
        let dest = root.join("dest-still-writing");
        let busy = engine
            .apply_wire(clone_command(&remote, &dest, agent))
            .expect("dispatch the clone")
            .status
            .and_then(|status| status.key)
            .expect("a keyed busy");
        let event = next_cloned_event(&mut engine);
        let reaction = engine.process_worker_event(event);
        // Held while the add runs, so its config save is still being written
        // when the clone asks whether the project exists.
        let held = crate::config_write::ConfigFileLock::acquire(&engine.paths.config_path)
            .expect("hold the config file");
        let followup = engine.drive_clone_followup(&reaction);
        drop(held);
        let mut statuses = followup.statuses;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !engine.pending_create_ops.is_empty() {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the create settles in time");
            statuses.extend(wire_statuses_from_reaction(
                &engine.process_worker_event(event),
            ));
        }
        assert!(
            engine
                .projects
                .iter()
                .any(|p| p.path == dest.to_string_lossy()),
            "the clone registers the project"
        );
        assert!(
            !statuses
                .iter()
                .any(|s| s.message.contains("the add did not say why")),
            "{agent}: the clone must not report a failure while its project is registered: {statuses:?}"
        );
        assert!(
            statuses
                .iter()
                .any(|s| s.tone == "busy" && s.message.contains("still writing")),
            "{agent}: the save's own progress status reaches the surfaces: {statuses:?}"
        );
        if agent == "main" {
            assert!(
                statuses
                    .iter()
                    .any(|s| s.key.as_deref() == Some(busy.as_str())
                        && s.message.contains("already exists")),
                "the clone ends as kept, the name being taken: {statuses:?}"
            );
        } else {
            assert!(
                followup.clear_keys.iter().any(|key| key == &busy),
                "the clone hands its agent to a create instead of ending it: {:?}",
                followup.clear_keys
            );
        }
    }

    /// A clone that reaches its project add while a config reload is running
    /// waits for the reload: nothing ends it meanwhile, and once the reload is
    /// over the project is added once and the clone hands its agent to a
    /// create, as it does with no reload in the way.
    #[test]
    fn a_clone_finished_during_a_config_reload_adds_the_project_and_its_agent_after_it() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let remote = crate::git::test_support::bare_remote_with_commit(&root);
        let (mut engine, _engine_dir) = test_engine();
        let dest = root.join("dest-during-reload");
        let busy = engine
            .apply_wire(clone_command(&remote, &dest, "agent"))
            .expect("dispatch the clone")
            .status
            .and_then(|status| status.key)
            .expect("a keyed busy");
        let event = next_cloned_event(&mut engine);
        let reaction = engine.process_worker_event(event);
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("a reload");
        assert!(engine.reloading, "the reload barrier is open");

        let mut chain = engine.drive_clone_followup(&reaction);
        assert!(
            !chain
                .statuses
                .iter()
                .any(|s| s.key.as_deref() == Some(busy.as_str()) && s.tone != "busy"),
            "the clone does not end while the reload runs: {:?}",
            chain.statuses
        );
        assert!(engine.projects.is_empty(), "the add waits for the reload");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while engine.sessions.is_empty() || !engine.pending_create_ops.is_empty() {
            let event = engine
                .worker_rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("the clone and its create settle in time");
            let reaction = engine.process_worker_event(event);
            let followup = engine.drive_clone_followup(&reaction);
            chain.statuses.extend(followup.statuses);
            chain.clear_keys.extend(followup.clear_keys);
            chain
                .statuses
                .extend(wire_statuses_from_reaction(&reaction));
        }

        assert_eq!(
            engine
                .projects
                .iter()
                .filter(|p| p.path == dest.to_string_lossy())
                .count(),
            1,
            "the project is added once: {:?}",
            chain.statuses
        );
        assert!(
            !chain
                .statuses
                .iter()
                .any(|s| s.message.contains("the add did not say why")),
            "{:?}",
            chain.statuses
        );
        assert!(
            chain.clear_keys.iter().any(|key| key == &busy),
            "the clone hands its agent to a create: {:?} {:?}",
            chain.clear_keys,
            chain.statuses
        );
        assert_eq!(engine.sessions.len(), 1, "{:?}", chain.statuses);
    }

    #[test]
    fn an_agent_name_taken_in_the_clone_adds_the_project_and_no_agent() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let remote = crate::git::test_support::bare_remote_with_commit(&root);
        for name in ["feature", "main"] {
            let (mut engine, _engine_dir) = test_engine();
            let dest = root.join(format!("dest-{name}"));
            engine
                .apply_wire(clone_command(&remote, &dest, name))
                .expect("dispatch the clone");
            let chain = drive_clone_chain(&mut engine);
            let finals = finals(&chain);
            assert_eq!(finals.len(), 1, "{name}: {finals:?}");
            assert_eq!(finals[0].tone, "warning", "{name}");
            for needle in [name, "already exists", "New agent"] {
                assert!(
                    finals[0].message.contains(needle),
                    "{name}: {}",
                    finals[0].message
                );
            }
            assert_eq!(engine.projects.len(), 1, "{name}");
            assert!(engine.sessions.is_empty(), "{name}");
        }

        check_a_late_branch_is_refused_by_the_create(&root, &remote);
        check_a_pull_request_head_nobody_serves(&root, &remote);
        let gh = crate::gh::probe_test_support::stand_in_gh(
            &root,
            &gh_prints(&pull_request_json("main")),
        );
        let (pr_remote, _) = remote_with_pull_request(&root.join("with-pr"));
        check_a_checked_out_pull_request_branch_asks_for_a_copy(&root, &gh, &pr_remote);
        std::fs::create_dir(root.join("with-default")).unwrap();
        let gh_default = gh_with_default_branch(&root.join("with-default"), "main", "main");
        check_an_agreed_copy_with_a_known_default(&root, &gh_default, &pr_remote);
        check_a_held_checkout_needs_a_copy(&root, &pr_remote);
        let gh_dir = root.join("add-gh");
        std::fs::create_dir(&gh_dir).unwrap();
        let gh_add = crate::gh::probe_test_support::stand_in_gh(
            &gh_dir,
            &gh_prints(&pull_request_json("pr-branch")),
        );
        check_a_folder_that_cannot_be_a_project(&root, &gh_add, &remote);
        check_a_plain_and_a_pull_request_clone_race(&root, &gh_default, &pr_remote);
        check_an_add_race_names_the_add(&root, &gh_add, &remote);
    }

    /// A branch that appears in the clone after the clone's own look is
    /// refused by the create itself, never attached to, in the clone's words.
    fn check_a_late_branch_is_refused_by_the_create(root: &Path, remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        let dest = root.join("dest-late");
        engine
            .apply_wire(clone_command(remote, &dest, "feature"))
            .expect("dispatch the clone");
        let chain = drive_clone_chain_with(&mut engine, |reaction| {
            if let EventReaction::AddProjectAfterClone(done) = reaction {
                done.cloned.name_taken = false;
            }
        });
        let finals = finals(&chain);
        assert_eq!(finals.len(), 1, "{finals:?}");
        assert_eq!(finals[0].tone, "error", "{}", finals[0].message);
        for needle in ["Cloned", "\"feature\"", "already exists", "New agent"] {
            assert!(finals[0].message.contains(needle), "{}", finals[0].message);
        }
        assert_eq!(engine.projects.len(), 1);
        assert!(
            engine.sessions.is_empty(),
            "the create attached to the branch"
        );
    }

    /// A pull request whose head branch the clone does not have and whose
    /// head the remote does not serve: the clone and the project stay, no
    /// agent is made, the final names the project and the agent, and the
    /// repository is free for the next request.
    fn check_a_pull_request_head_nobody_serves(root: &Path, remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        let gh = crate::gh::probe_test_support::stand_in_gh(
            root,
            &gh_prints(&pull_request_json("ghost-branch")),
        );
        serve_pull_requests(&mut engine, &gh, remote);
        let dest = root.join("dest-pull-request");
        engine
            .apply_wire(pull_request_clone_command("acme/widget", &dest, None))
            .expect("dispatch the pull request clone");
        let chain = drive_clone_chain(&mut engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0].tone, "error", "{}", ended[0].message);
        assert!(
            ended[0].message.starts_with("Cloned"),
            "{}",
            ended[0].message
        );
        for needle in ["\"dest-pull-request\"", "\"ghost-branch\"", "PR #7"] {
            assert!(ended[0].message.contains(needle), "{}", ended[0].message);
        }
        assert_eq!(engine.projects.len(), 1);
        assert!(engine.sessions.is_empty());
        assert!(dest.join(".git").exists(), "the clone was not kept");
        assert!(!engine.is_in_flight(&InFlightKey::CloneRepository(
            "github.com/acme/widget".to_string()
        )));
    }

    /// A pull request whose branch is the one the clone has checked out
    /// needs a review copy, and nothing before the clone could say so (this
    /// `gh` cannot name the default branch), so the create refuses and asks
    /// once the project exists. The project stays, the sentence says the
    /// agent still needs an answer rather than naming a box the user cannot
    /// see, and the question carries what a surface needs to reopen New
    /// agent from PR for that project. An agreement given for another
    /// reason does not cover this copy.
    fn check_a_checked_out_pull_request_branch_asks_for_a_copy(
        root: &Path,
        gh: &Path,
        pr_remote: &Path,
    ) {
        for (index, command) in [
            pull_request_clone_command("acme/widget", &root.join("dest-checked-out-0"), None),
            agreeing_to_a_copy_for(
                pull_request_clone_command("acme/widget", &root.join("dest-checked-out-1"), None),
                "diverged",
                None,
            ),
            agreeing_to_a_copy_for(
                pull_request_clone_command("acme/widget", &root.join("dest-checked-out-2"), None),
                "busy",
                Some("wrong-review"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut engine, _engine_dir) = test_engine();
            serve_pull_requests(&mut engine, gh, pr_remote);
            let dest = root.join(format!("dest-checked-out-{index}"));
            engine
                .apply_wire(command)
                .expect("dispatch the pull request clone");
            let chain = drive_clone_chain(&mut engine);
            let ended = self::finals(&chain);
            assert_eq!(ended.len(), 1, "{ended:?}");
            let Some(crate::status_text::StatusAsk::ReviewCopy(ask)) = &ended[0].ask else {
                panic!("the question was lost: {:?}", ended[0]);
            };
            assert_eq!(engine.projects.len(), 1, "the project stays");
            assert_eq!(
                ask.project_id.as_deref(),
                Some(engine.projects[0].id.as_str())
            );
            assert_eq!(
                ask.pull_request,
                Some(crate::pr_reference::PullRequestCloneTarget {
                    host: "github.com".to_string(),
                    owner_repo: "acme/widget".to_string(),
                    number: 7,
                })
            );
            assert!(
                ask.warned.starts_with("busy:#7:main-review:"),
                "{}",
                ask.warned
            );
            assert_eq!(
                ended[0].message,
                format!(
                    "Cloned https://github.com/acme/widget.git into {dest} and added project \
                     \"dest-checked-out-{index}\". Agent \"main\" still needs your answer on a \
                     review copy: Branch \"main\" is checked out in the project folder \"{dest}\". \
                     Creating this agent from PR #7 needs a separate review copy on \
                     \"main-review\", and pushes from this agent would land on \"main-review\", \
                     not on the pull request. To go ahead anyway, use New agent from PR in \
                     project \"dest-checked-out-{index}\" and tick Create a review copy.",
                    dest = dest.display()
                )
            );
            assert!(engine.sessions.is_empty());
        }
    }

    /// The same pull request, with the default branch known before the
    /// clone: the agreement that was asked for lets the clone end in the
    /// agent on the copy, and the project still leads with the default.
    fn check_an_agreed_copy_with_a_known_default(root: &Path, gh: &Path, pr_remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, gh, pr_remote);
        let dest = root.join("dest-agreed");
        engine
            .apply_wire(agreeing_to_a_copy_for(
                pull_request_clone_command("acme/widget", &dest, None),
                "busy",
                Some("main-review"),
            ))
            .expect("dispatch the agreed pull request clone");
        drive_clone_chain(&mut engine);
        assert_eq!(engine.projects.len(), 1);
        assert_eq!(engine.projects[0].leading_branch.as_deref(), Some("main"));
        let branches: Vec<_> = engine
            .sessions
            .iter()
            .filter_map(|s| s.branch_name())
            .collect();
        assert_eq!(branches, vec!["main-review"]);
    }

    /// A checkout that has the pull request's branch out needs a copy, and
    /// the folder says so before anything is added: refused without the
    /// agreement, and with it the agent goes on the copy while the folder
    /// keeps its branch.
    fn check_a_held_checkout_needs_a_copy(root: &Path, pr_remote: &Path) {
        let held_gh_dir = root.join("held-gh");
        std::fs::create_dir(&held_gh_dir).unwrap();
        let held_gh = crate::gh::probe_test_support::stand_in_gh(
            &held_gh_dir,
            &gh_prints(&pull_request_json("feature")),
        );
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, &held_gh, pr_remote);
        let folder = checkout_of_widget(root, "held-refused", pr_remote, "");
        engine
            .apply_wire(pull_request_add_command("acme/widget", &folder, None))
            .expect("dispatch the add");
        let chain = drive_clone_chain(&mut engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert!(
            ended[0].message.starts_with(&format!(
                "Branch \"feature\" is checked out in the project folder \"{}\".",
                folder.display()
            )) && ended[0].message.ends_with(
                " To go ahead anyway, tick Create a review copy and press Add this folder as a \
                 project again. Nothing was added.",
            ),
            "{}",
            ended[0].message
        );
        assert!(engine.projects.is_empty() && engine.sessions.is_empty());
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, &held_gh, pr_remote);
        let crowded = checkout_of_widget(root, "held-crowded", pr_remote, "");
        for n in 1..=20 {
            let name = if n == 1 {
                "feature-review".to_string()
            } else {
                format!("feature-review-{n}")
            };
            let out = crate::git::test_support::git_command()
                .arg("-C")
                .arg(&crowded)
                .args(["branch", &name])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        engine
            .apply_wire(agreeing_to_a_copy_for(
                pull_request_add_command("acme/widget", &crowded, None),
                "busy",
                Some("feature-review"),
            ))
            .expect("dispatch the add");
        let chain = drive_clone_chain(&mut engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(
            ended[0].message,
            format!(
                "Branch \"feature\" is checked out at \"{}\" and every name up to \
                 \"feature-review-20\" is taken. Type another name for the agent from PR #7. \
                 Nothing was added.",
                crowded.display()
            )
        );
        assert_eq!(engine.projects, []);
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, &held_gh, pr_remote);
        let folder = checkout_of_widget(root, "held-agreed", pr_remote, "");
        engine
            .apply_wire(agreeing_to_a_copy_for(
                pull_request_add_command("acme/widget", &folder, None),
                "busy",
                Some("feature-review"),
            ))
            .expect("dispatch the agreed add");
        drive_clone_chain(&mut engine);
        let branches: Vec<_> = engine
            .sessions
            .iter()
            .filter_map(|s| s.branch_name())
            .collect();
        assert_eq!(branches, vec!["feature-review"]);
        assert_eq!(engine.projects[0].current_branch, "feature");
    }

    /// A folder that cannot be registered as a project stays exactly as it
    /// was, and the final says so without claiming a clone.
    fn check_a_folder_that_cannot_be_a_project(root: &Path, gh_add: &Path, remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, gh_add, remote);
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        let folder = checkout_of_widget(root, "dest-add-fails", remote, "");
        engine
            .apply_wire(pull_request_add_command("acme/widget", &folder, None))
            .expect("dispatch the add");
        let chain = drive_clone_chain(&mut engine);
        let ended = self::finals(&chain);
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0].tone, "warning", "{}", ended[0].message);
        assert!(ended[0].sticky, "{}", ended[0].message);
        assert!(
            ended[0]
                .message
                .starts_with(&format!("Couldn't add {} as a project: ", folder.display()))
                && ended[0]
                    .message
                    .ends_with(" The folder is untouched, and no agent was created."),
            "{}",
            ended[0].message
        );
        assert!(engine.projects.is_empty() && engine.sessions.is_empty());
        assert_eq!(
            std::fs::read_to_string(folder.join("notes.txt")).unwrap(),
            "mine"
        );
        assert!(!engine.is_in_flight(&InFlightKey::CloneRepository(
            "github.com/acme/widget".to_string()
        )));
    }

    /// A plain clone of the same repository is refused while a pull request
    /// clone of it runs, and the other way round.
    fn check_a_plain_and_a_pull_request_clone_race(root: &Path, gh: &Path, pr_remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, gh, pr_remote);
        let plain = |path: &Path| WireCommand::CloneProject {
            url: "https://github.com/acme/widget.git".to_string(),
            path: path.to_string_lossy().into_owned(),
            agent_name: Some("agent".to_string()),
            random_name: false,
            pull_request: None,
            add_existing: false,
            review_copy: crate::clone_project::UpfrontReviewCopy::default(),
        };
        let (one, two) = (root.join("race-one"), root.join("race-two"));
        engine
            .apply_wire(pull_request_clone_command("acme/widget", &one, None))
            .expect("the pull request clone is accepted");
        let refused = engine
            .apply_wire(plain(&two))
            .expect_err("a plain clone of the same repository is refused")
            .to_string();
        assert_eq!(
            refused,
            "dux is already cloning github.com/acme/widget for a new agent. Wait for it to \
             finish, then try the clone again.",
            "a plain clone is not told to use New agent from PR"
        );
        drive_clone_chain(&mut engine);
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, gh, pr_remote);
        engine.apply_wire(plain(&one)).expect("accepted");
        let refused = engine
            .apply_wire(pull_request_clone_command("acme/widget", &two, None))
            .expect_err("a pull request clone is refused while a plain one runs")
            .to_string();
        assert!(refused.contains("already cloning"), "{refused}");
        drive_clone_chain(&mut engine);
    }

    /// While an add runs, what refuses a second request says it is an add
    /// that holds the folder or the repository, never a clone.
    fn check_an_add_race_names_the_add(root: &Path, gh_add: &Path, remote: &Path) {
        let (mut engine, _engine_dir) = test_engine();
        serve_pull_requests(&mut engine, gh_add, remote);
        let one = checkout_of_widget(root, "race-add-one", remote, "");
        let two = checkout_of_widget(root, "race-add-two", remote, "");
        engine
            .apply_wire(pull_request_add_command("acme/widget", &one, None))
            .expect("the add is accepted");
        let again = |engine: &mut Engine, command: WireCommand| {
            engine
                .apply_wire(command)
                .expect_err("refused while the add runs")
                .to_string()
        };
        assert_eq!(
            again(
                &mut engine,
                pull_request_add_command("acme/widget", &two, None)
            ),
            "dux is already adding a checkout of github.com/acme/widget for a new agent. Wait \
             for it to finish, then use New agent from PR again."
        );
        assert_eq!(
            again(
                &mut engine,
                pull_request_add_command("acme/widget", &one, None)
            ),
            format!(
                "dux is already adding {} as a project. Wait for it to finish, or pick \
                 another folder.",
                one.display()
            )
        );
        // The routes that would write a repository into the same folder word
        // their refusal the same way, and the folder is a name chip there.
        let refusal = engine
            .clone_running_refusal(&one)
            .expect("the add holds the folder");
        assert!(
            refusal
                .segments
                .as_deref()
                .expect("built from parts")
                .iter()
                .any(|segment| matches!(
                    segment,
                    crate::prose::ProseSegment::Name { name, .. }
                        if *name == one.display().to_string()
                )),
            "the held folder is a chip in {:?}",
            refusal.message
        );
        assert_eq!(
            refusal.to_string(),
            format!(
                "dux is adding {} as a project for a pull request. Please wait for it to \
                 finish.",
                one.display()
            )
        );
        drive_clone_chain(&mut engine);
    }

    /// The next clone worker's event `engine` receives, every other worker
    /// event on the way processed.
    fn next_cloned_event(engine: &mut Engine) -> WorkerEvent {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .expect("the clone worker's event");
            if matches!(event, WorkerEvent::RepositoryCloned { .. }) {
                break event;
            }
            engine.process_worker_event(event);
        }
    }

    /// The failure a clone worker that stopped unexpectedly sends for the clone
    /// of the repository `key` into `path`, under `status_op_id`.
    fn stopped_clone_event(status_op_id: Option<String>, path: &Path, key: &str) -> WorkerEvent {
        WorkerEvent::RepositoryCloned {
            status_op_id,
            path: path.to_path_buf(),
            agent_name: String::new(),
            repository_key: Some(key.to_string()),
            mode: crate::clone_project::CloneMode::Clone,
            result: Err(crate::clone_project::CloneOutcome::Failed(
                "The clone worker stopped unexpectedly.".into(),
            )),
        }
    }

    #[test]
    fn a_repository_is_free_for_another_pull_request_clone_after_every_way_one_ends() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (remote, _) = remote_with_pull_request(&root);
        let gh = |name: &str, body: String| {
            let dir = root.join(name);
            std::fs::create_dir(&dir).unwrap();
            crate::gh::probe_test_support::stand_in_gh(&dir, &body)
        };
        let gh_ok = gh("gh-ok", gh_prints(&pull_request_json("feature")));
        let gh_ghost = gh("gh-ghost", gh_prints(&pull_request_json("ghost-branch")));
        let gh_gone = gh(
            "gh-gone",
            "echo 'no pull requests found' >&2; exit 1".to_string(),
        );
        let missing_remote = root.join("missing.git");
        let key = "github.com/acme/widget".to_string();
        for (index, what) in [
            "a worker refusal",
            "a git failure",
            "a worker that panicked",
            "a project that could not be added",
            "an agent that could not be created",
            "an agent that was created",
            "a clone whose operation is no longer pending",
            "a failure whose operation is no longer pending",
        ]
        .into_iter()
        .enumerate()
        {
            let (mut engine, _engine_dir) = test_engine();
            let (program, from) = match what {
                "a worker refusal" => (&gh_gone, &remote),
                "a git failure" => (&gh_ok, &missing_remote),
                "an agent that could not be created" => (&gh_ghost, &remote),
                _ => (&gh_ok, &remote),
            };
            serve_pull_requests(&mut engine, program, from);
            if what == "a project that could not be added" {
                engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
            }
            let first = root.join(format!("first-{index}"));
            let busy = engine
                .apply_wire(pull_request_clone_command("acme/widget", &first, None))
                .unwrap_or_else(|refused| panic!("{what}: {refused}"))
                .status
                .and_then(|status| status.key)
                .expect("a keyed busy");
            match what {
                "a worker that panicked" => {
                    let WorkerEvent::RepositoryCloned { status_op_id, .. } =
                        next_cloned_event(&mut engine)
                    else {
                        unreachable!()
                    };
                    engine.process_worker_event(stopped_clone_event(status_op_id, &first, &key));
                }
                "a clone whose operation is no longer pending" => {
                    let event = next_cloned_event(&mut engine);
                    engine.clones.pending.clear();
                    let reaction = engine.process_worker_event(event);
                    let followup = engine.drive_clone_followup(&reaction);
                    assert_eq!(followup.clear_keys, vec![busy.clone()], "{what}");
                }
                "a failure whose operation is no longer pending" => {
                    next_cloned_event(&mut engine);
                    engine.clones.pending.clear();
                    let reaction = engine.process_worker_event(stopped_clone_event(
                        Some(busy.clone()),
                        &first,
                        &key,
                    ));
                    // The final replaces the busy that is still on screen.
                    let ended = wire_statuses_from_reaction(&reaction);
                    assert_eq!(ended.len(), 1, "{what}: {ended:?}");
                    assert_eq!(ended[0].tone, "error", "{what}");
                    assert_eq!(ended[0].key.as_deref(), Some(busy.as_str()), "{what}");
                }
                _ => {
                    drive_clone_chain(&mut engine);
                }
            }
            let second = root.join(format!("second-{index}"));
            engine
                .apply_wire(pull_request_clone_command("acme/widget", &second, None))
                .unwrap_or_else(|refused| panic!("{what}: the repository stayed held: {refused}"));
            drive_clone_chain(&mut engine);
        }
    }

    #[test]
    fn a_user_and_token_in_the_address_reach_no_status_or_log_line() {
        let tmp = crate::test_scratch::ScratchDir::new();
        let dest = std::fs::canonicalize(tmp.path()).unwrap().join("dest");
        // A transport git has no helper for, so it fails without the network.
        let url = "nohelper://me:ghp_secret@example.invalid/repo.git";
        let (mut engine, _engine_dir) = test_engine();
        let (outcome, mut logged) = crate::logger::capture_for_test(|| {
            engine.apply_wire(clone_command(Path::new(url), &dest, "agent"))
        });
        let busy = outcome.expect("dispatch the clone").status.unwrap();
        assert!(
            busy.message.contains("nohelper://example.invalid/repo.git"),
            "{}",
            busy.message
        );
        let chain = drive_clone_chain(&mut engine);
        // The worker logs on its own thread, so run its job here as well.
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        let ((), worker_lines) = crate::logger::capture_for_test(|| {
            crate::clone_project::run_clone_job(
                crate::clone_project::CloneJob {
                    status_op_id: "op-direct".to_string(),
                    url: url.to_string(),
                    destination: dest.clone(),
                    agent_name: "agent".to_string(),
                    stall: std::time::Duration::from_secs(60),
                    processes: crate::git::CloneProcesses::default(),
                    pull_request: None,
                    repository_key: None,
                    mode: crate::clone_project::CloneMode::Clone,
                    git_env: Vec::new(),
                },
                &worker_tx,
            );
        });
        logged.extend(worker_lines);
        let reaction = engine.process_worker_event(worker_rx.recv().unwrap());
        let mut said: Vec<String> = std::iter::once(&busy)
            .chain(&chain.statuses)
            .map(|status| format!("{status:?}"))
            .collect();
        said.extend(
            wire_statuses_from_reaction(&reaction)
                .iter()
                .map(|status| format!("{status:?}")),
        );
        assert!(
            logged.iter().any(|line| line.contains("example.invalid")),
            "the worker logs the clone: {logged:?}"
        );
        assert_eq!(finals(&chain).len(), 1, "{:?}", chain.statuses);
        for text in said.iter().chain(&logged) {
            assert!(!text.contains("ghp_secret"), "a token got out: {text}");
            assert!(!text.contains("//me"), "a user got out: {text}");
        }
    }

    #[test]
    fn apply_wire_add_project_checkout_default_rejects_heuristic() {
        // `git init` repo (no origin/HEAD) on a non-main branch yields the
        // Heuristic warning, which never offers "Check Out & Add". The wire
        // refuses synchronously rather than guessing a default branch.
        let repo = init_repo_on_feature_branch("trunk");
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: repo.path().to_string_lossy().into_owned(),
                name: String::new(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("Cannot determine a default branch to check out"),
            "err: {err}"
        );
        assert_eq!(current_git_branch(repo.path()), "feature");
        assert_eq!(engine.projects, []);
    }

    #[test]
    fn apply_wire_add_project_checkout_default_rejects_non_repo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: dir.path().to_string_lossy().into_owned(),
                name: String::new(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string().contains("not a git repository"),
            "err: {err}"
        );
    }

    #[test]
    fn add_project_checkout_default_busy_is_keyed() {
        // Known default ("main") differs from HEAD ("feature/x"): the wire
        // returns a busy carrying the add-project op's opaque correlation id so
        // the web can replace it when the switch worker (or the inline add)
        // resolves the op.
        let (_origin, _clone, work) = clone_repo_on_feature_branch("main");
        let path_str = work.to_string_lossy().to_string();
        let (mut engine, _tmp) = test_engine();

        let outcome = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: path_str.clone(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("add-checkout");
        let status = outcome.status.expect("busy status");
        assert_eq!(status.tone, "busy");
        let key = status.key.as_deref().expect("add busy must be keyed");
        assert!(
            key.starts_with("op-"),
            "add-project-checkout busy must carry the StatusOp's opaque id, got {key:?}"
        );
        assert!(
            engine.pending_web_add_project_ops.contains_key(key),
            "the add-project op must be registered under its busy key"
        );
        // Let the switch worker finish before the fixture repositories drop: a
        // `git switch` still writing into the clone while its TempDir is being
        // removed leaves the scratch directory behind in the temp directory.
        drive_add_project_chain(&mut engine);
    }

    // Needs at least one commit to detach from.
    fn detach_head(repo: &std::path::Path) {
        let ok = crate::git::test_support::git_command()
            .args([
                "-C",
                repo.to_string_lossy().as_ref(),
                "checkout",
                "--detach",
                "HEAD",
            ])
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git checkout --detach HEAD failed");
    }

    #[test]
    fn add_project_checkout_default_on_detached_with_origin_head_uses_remote_default() {
        // A cloned repo has origin/HEAD set. Detach HEAD, then verify the command
        // succeeds by falling back to the remote default branch.
        let (_origin, _clone, work) = clone_repo_on_feature_branch("main");
        detach_head(&work);
        let (mut engine, _tmp) = test_engine();

        let outcome = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: work.to_string_lossy().into_owned(),
                name: "Detached".to_string(),
                checked: None,
            })
            .expect("should succeed: origin/HEAD resolves to main");
        let status = outcome.status.expect("busy status");
        assert_eq!(status.tone, "busy");
        assert!(
            status.message.contains("main"),
            "busy message should reference the remote default branch 'main', got: {}",
            status.message
        );
        // Drive the chain to confirm success.
        let statuses = drive_add_project_chain(&mut engine);
        let final_status = statuses.last().expect("final status");
        assert_eq!(
            final_status.tone, "info",
            "expected success, got: {final_status:?}"
        );
    }

    #[test]
    fn add_project_checkout_default_on_detached_without_origin_head_returns_clear_error() {
        // A local-only repo (no remote) on detached HEAD: no origin/HEAD to fall back
        // to, so the command must bail with a message mentioning "detached".
        let repo = init_repo_on_feature_branch("main");
        detach_head(repo.path());
        let (mut engine, _tmp) = test_engine();

        let err = engine
            .apply_wire(WireCommand::AddProjectCheckoutDefault {
                path: repo.path().to_string_lossy().into_owned(),
                name: String::new(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string().contains("detached"),
            "expected 'detached' in error, got: {err}"
        );
        assert!(
            engine.projects.is_empty(),
            "no project should be added on error"
        );
    }

    #[test]
    fn wire_to_command_reload_config_maps_to_command() {
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::ReloadConfig {})
            .expect("reconstruct");
        assert!(matches!(cmd, Command::ReloadConfig));
    }

    #[test]
    fn wire_to_command_recover_config_maps_to_command() {
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::RecoverConfig {})
            .expect("reconstruct");
        assert!(matches!(cmd, Command::RecoverConfig));
    }

    #[test]
    fn wire_to_command_update_project_startup_command_builds_persist_action() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let cmd = engine
            .wire_to_command(WireCommand::UpdateProjectStartupCommand {
                project_id: "p1".to_string(),
                startup_command: Some("echo hi".to_string()),
            })
            .expect("reconstruct");
        match cmd {
            Command::PersistProject { action, .. } => match *action {
                ProjectPersistenceAction::UpdateStartupCommand {
                    project_id,
                    project_name,
                    startup_command,
                } => {
                    assert_eq!(project_id, "p1");
                    assert_eq!(project_name, "p1-name");
                    assert_eq!(startup_command.as_deref(), Some("echo hi"));
                }
                other => panic!("expected UpdateStartupCommand, got {other:?}"),
            },
            _ => panic!("expected Command::PersistProject variant"),
        }
    }

    #[test]
    fn wire_to_command_update_project_unknown_project_errors() {
        let (engine, _tmp) = test_engine();
        let result = engine.wire_to_command(WireCommand::UpdateProjectStartupCommand {
            project_id: "ghost".to_string(),
            startup_command: None,
        });
        let err = result.map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("unknown project"), "err: {err}");
    }

    /// The project row `p1` (named `p1-name`) in the database and in memory.
    fn engine_with_project_p1() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        std::fs::write(&engine.paths.config_path, "# dux config\n").expect("seed config");
        engine
            .session_store
            .upsert_project(&crate::config::ProjectConfig {
                id: "p1".to_string(),
                path: "/repo".to_string(),
                name: Some("p1-name".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::new(),
            })
            .expect("seed the project row");
        engine.projects.push(sample_project("p1", "/repo"));
        (engine, tmp)
    }

    fn set_startup_command(engine: &mut Engine, command: &str) -> String {
        engine
            .dispatch_project_setting(WireCommand::UpdateProjectStartupCommand {
                project_id: "p1".to_string(),
                startup_command: Some(command.to_string()),
            })
            .expect("handed to the worker")
    }

    /// The next project-persistence completion, as the drain hands it on.
    fn next_project_saved(engine: &mut Engine) -> crate::engine::ProjectPersistenceOutcome {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the save completes");
            if let EventReaction::ProjectPersistenceOutcome(outcome) =
                engine.process_worker_event(event)
            {
                return *outcome;
            }
        }
    }

    fn stored_startup_command(engine: &Engine) -> Option<String> {
        engine.session_store.load_projects().expect("read back")[0]
            .startup_command
            .clone()
    }

    /// A project setting a client asked for completes under the id it was
    /// handed, and only once the database holds it, so a caller waiting on
    /// that id answers with the write's own outcome.
    #[test]
    fn a_project_setting_completes_under_its_id_once_it_is_in_the_database() {
        let (mut engine, _tmp) = engine_with_project_p1();

        let id = set_startup_command(&mut engine, "make setup");
        let outcome = next_project_saved(&mut engine);

        assert_eq!(outcome.status_op_id.as_deref(), Some(id.as_str()));
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::StartupCommandUpdated { .. }
        ));
        assert_eq!(
            stored_startup_command(&engine).as_deref(),
            Some("make setup")
        );
        assert_eq!(
            engine.projects[0].startup_command.as_deref(),
            Some("make setup")
        );
    }

    /// A save whose database write fails completes as that failure under its
    /// id, and changes nothing in memory.
    #[test]
    fn a_project_setting_whose_database_write_fails_completes_as_a_failure() {
        let (mut engine, _tmp) = engine_with_project_p1();
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .unwrap()
            .execute("DROP TABLE projects", [])
            .unwrap();

        let id = set_startup_command(&mut engine, "make setup");
        let outcome = next_project_saved(&mut engine);

        assert_eq!(outcome.status_op_id.as_deref(), Some(id.as_str()));
        assert!(
            matches!(
                outcome.view,
                ProjectPersistenceView::PersistenceFailed { .. }
            ),
            "{:?}",
            outcome.view
        );
        assert_eq!(engine.projects[0].startup_command, None);
    }

    /// A second save of a project that arrives while an earlier save of it is
    /// still being written is refused and writes nothing, so an older save can
    /// never land after a newer one; a save sent once the first has ended lands.
    #[test]
    fn an_older_project_save_cannot_land_after_a_newer_one() {
        let (mut engine, _tmp) = engine_with_project_p1();
        let held = crate::changes_lane::ticket(&crate::engine::project_persistence_lane(
            &engine.paths.sessions_db_path,
        ))
        .wait();

        let older = set_startup_command(&mut engine, "older");
        let refused = engine
            .dispatch_project_setting(WireCommand::UpdateProjectStartupCommand {
                project_id: "p1".to_string(),
                startup_command: Some("newer".to_string()),
            })
            .expect_err("a save arriving while an earlier one is written is refused");
        assert_eq!(
            refused.to_string(),
            crate::operations::project_change_still_saving()
        );
        drop(held);

        let first = next_project_saved(&mut engine);
        assert_eq!(first.status_op_id.as_deref(), Some(older.as_str()));
        assert_eq!(stored_startup_command(&engine).as_deref(), Some("older"));
        assert_eq!(engine.projects[0].startup_command.as_deref(), Some("older"));

        let later = set_startup_command(&mut engine, "later");
        let landed = next_project_saved(&mut engine);
        assert_eq!(landed.status_op_id.as_deref(), Some(later.as_str()));
        assert_eq!(stored_startup_command(&engine).as_deref(), Some("later"));
        assert_eq!(engine.projects[0].startup_command.as_deref(), Some("later"));
    }

    /// `apply_wire` cannot answer a project setting before it is written: it
    /// refuses one, naming the call that waits for the write, and nothing is
    /// handed to the worker.
    #[test]
    fn apply_wire_refuses_a_project_setting_it_would_answer_before_the_write() {
        let (mut engine, _tmp) = engine_with_project_p1();

        let err = engine
            .apply_wire(WireCommand::UpdateProjectStartupCommand {
                project_id: "p1".to_string(),
                startup_command: Some("make setup".to_string()),
            })
            .expect_err("answering before the write is refused");

        assert!(
            err.to_string().contains("dispatch_project_setting"),
            "{err:#}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "nothing was handed to the worker"
        );
        assert_eq!(stored_startup_command(&engine), None);
    }

    /// A browser's project setting is registered as the web's own until its
    /// completion, so the drainer leaves its config.toml write and its report
    /// to the web layer.
    #[test]
    fn a_dispatched_project_setting_routes_its_completion_to_the_web() {
        let (mut engine, _tmp) = engine_with_project_p1();

        let id = set_startup_command(&mut engine, "make setup");
        assert!(engine.pending_web_project_saves.contains(&id));
        let reaction =
            EventReaction::ProjectPersistenceOutcome(Box::new(next_project_saved(&mut engine)));

        assert_eq!(
            engine.followup_owner(&reaction),
            crate::engine::FollowupOwner::Web
        );
        // Once the web has answered it, the same id is nobody's to skip.
        engine.pending_web_project_saves.remove(&id);
        assert_eq!(
            engine.followup_owner(&reaction),
            crate::engine::FollowupOwner::Drainer
        );
    }

    #[test]
    fn a_project_deletion_that_ends_inside_the_call_answers_its_final_beside_its_busy() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));

        let outcome = engine
            .apply_wire(WireCommand::DeleteProject {
                project_id: "p1".to_string(),
            })
            .expect("apply_wire");

        let busy = outcome.status.expect("the deletion's busy");
        assert_eq!(busy.tone, "busy");
        let settled = outcome.settled.expect("the deletion's final");
        assert_eq!(settled.key, busy.key);
        assert_eq!(settled.tone, "info");
        assert!(
            settled.message.starts_with("Deleted project "),
            "{}",
            settled.message
        );
    }

    #[test]
    fn apply_wire_delete_session_inline_removes_session() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // The web delete path must also drop the activity stamp: this is the
        // engine-side cleanup; no TUI App caller exists on this path to do it.
        engine
            .pty_activity
            .insert("s1".to_string(), std::time::Instant::now());

        let outcome = engine
            .apply_wire(WireCommand::DeleteSession {
                branches: None,
                session_id: "s1".to_string(),
                delete_worktree: false,
                delete_branch: None,
                delete_folder: None,
            })
            .expect("apply_wire");
        let status = outcome.status.expect("status");
        assert!(
            status.message.contains("Deleted claude agent \"s1-title\""),
            "unexpected status: {}",
            status.message
        );
        assert!(!engine.sessions.iter().any(|s| s.id == "s1"));
        assert!(
            !engine.pty_activity.contains_key("s1-slot"),
            "deleting a session over the wire must clear its activity stamp"
        );
        assert_eq!(outcome.not_made, None);
    }

    /// An inline agent delete whose record could not be removed is a delete
    /// that failed, not one that waits for something.
    #[test]
    fn apply_wire_delete_session_whose_cleanup_fails_is_not_made_as_failed() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .unwrap()
            .execute("DROP TABLE session_prs", [])
            .unwrap();

        let outcome = engine
            .apply_wire(WireCommand::DeleteSession {
                branches: None,
                session_id: "s1".to_string(),
                delete_worktree: false,
                delete_branch: None,
                delete_folder: None,
            })
            .expect("apply_wire");

        let status = outcome.status.expect("status");
        assert_eq!(status.tone, "error", "{status:?}");
        assert_eq!(outcome.not_made, Some(NotMade::Failed));
        assert!(engine.sessions.iter().any(|s| s.id == "s1"));
    }

    /// A create refused while another create holds the one-at-a-time guard says
    /// so, naming the record that follows the create holding it.
    #[test]
    fn a_create_while_another_runs_is_not_made_naming_the_holder() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", &repo.path().to_string_lossy()));
        engine.mark_in_flight(crate::engine::InFlightKey::CreateAgent);
        engine.open_operation("op-first", crate::operations::OperationKind::AgentCreate);
        engine.operations.set_create_guard("op-first");

        let outcome = engine
            .apply_wire(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: "second".to_string(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            })
            .expect("apply_wire");

        let status = outcome.status.expect("status");
        assert_eq!(status.message, crate::operations::CREATE_IN_FLIGHT_REFUSAL);
        assert_eq!(
            outcome.not_made,
            Some(NotMade::CreateInFlight {
                operation: Some("op-first".to_string())
            })
        );
    }

    #[test]
    fn wire_statuses_passes_through_status() {
        let r = EventReaction::Status(StatusUpdate::error("boom"));
        let s = wire_statuses_from_reaction(&r);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].tone, "error");
        assert_eq!(s[0].message, "boom");
    }

    #[test]
    fn wire_statuses_launch_failure_view_is_empty_followup_emits_the_final() {
        // Reconnect / force-restart launch failures are resolved per-surface in
        // `drive_web_launch_followup` (see its own tests), so the bare View emits
        // nothing through `wire_statuses_from_reaction`.
        let r =
            EventReaction::AgentLaunchFailedView(Box::new(AgentLaunchFailedOutcome::Reconnect {
                session_id: "s1".to_string(),
                agent_label: "feat".to_string(),
                message: "nope".to_string().into(),
            }));
        assert_eq!(wire_statuses_from_reaction(&r), Vec::<WireStatus>::new());
    }

    #[test]
    fn wire_statuses_resume_fallback_is_silent() {
        let r = EventReaction::AgentLaunchFailedView(Box::new(
            AgentLaunchFailedOutcome::ResumeFallback,
        ));
        assert_eq!(wire_statuses_from_reaction(&r), Vec::<WireStatus>::new());
    }

    #[test]
    fn wire_statuses_create_view_is_empty_engine_emits_the_final() {
        // The create success / startup-error finals are resolved ENGINE-SIDE
        // against the shared create op and ride alongside the View as a sibling
        // `Status` in the same `Multi`. `wire_statuses_from_reaction` on the bare
        // View therefore emits nothing: the sibling `Status` is surfaced by the
        // `EventReaction::Status` arm. (The engine-side resolution is covered in
        // `engine::events` tests, where the private op registry is accessible.)
        let committed = crate::engine::AgentLaunchReadyOutcome {
            session: sample_session("s1", "p1", "feat"),
            tab_id: "s1".to_string(),
            pty_size: (24, 80),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::CreateCommitted {
                status_message: "Launched agent \"feat\".".to_string().into(),
                startup_result_error: None,
            },
        };
        assert_eq!(
            wire_statuses_from_reaction(&EventReaction::AgentLaunchReadyView(Box::new(committed))),
            Vec::<WireStatus>::new()
        );

        let startup_failed = crate::engine::AgentLaunchReadyOutcome {
            session: sample_session("s1", "p1", "feat"),
            tab_id: "s1".to_string(),
            pty_size: (24, 80),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::CreatePersistFailed {
                error: "db error".to_string(),
            },
        };
        assert_eq!(
            wire_statuses_from_reaction(&EventReaction::AgentLaunchReadyView(Box::new(
                startup_failed
            ))),
            Vec::<WireStatus>::new()
        );
    }

    #[test]
    fn wire_statuses_flattens_multi() {
        let r = EventReaction::Multi(vec![
            EventReaction::Status(StatusUpdate::info("a")),
            EventReaction::Nothing,
            EventReaction::Status(StatusUpdate::busy("b")),
        ]);
        assert_eq!(wire_statuses_from_reaction(&r).len(), 2);
    }

    #[test]
    fn apply_wire_stage_file_stages_in_real_repo() {
        let repo = init_repo();
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().into_owned();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::StageFile {
                session_id: "s1".to_string(),
                path: "a.txt".to_string(),
            })
            .expect("apply_wire");
        // The stage runs on a worker: the outcome is its busy, and the index
        // changes once the worker reports.
        assert_eq!(outcome.status.expect("a busy").tone, "busy");
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("the stage reports");
            if matches!(event, crate::worker::WorkerEvent::StatusOpCompleted { .. }) {
                break;
            }
        }

        let staged = crate::git::test_support::git_command()
            .args(["diff", "--cached", "--name-only"])
            .current_dir(repo.path())
            .output()
            .expect("git diff");
        let names = String::from_utf8_lossy(&staged.stdout);
        assert!(names.contains("a.txt"), "staged names: {names}");
    }

    #[test]
    fn apply_wire_set_last_focused_tab_is_silent_and_persists() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let outcome = engine
            .apply_wire(WireCommand::SetLastFocusedTab {
                session_id: "s1".to_string(),
                tab_id: Some("tab-1".to_string()),
            })
            .expect("apply_wire");

        // No toast for a focus-memory write: high frequency and user-paced.
        assert!(outcome.status.is_none());
        assert_eq!(
            engine.sessions[0].last_focused_tab.as_deref(),
            Some("tab-1")
        );

        let spine = engine.spine();
        let view = spine
            .sessions
            .iter()
            .find(|s| s.id == "s1")
            .expect("session view");
        assert_eq!(view.last_focused_tab.as_deref(), Some("tab-1"));
    }

    #[test]
    fn apply_wire_set_last_focused_tab_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::SetLastFocusedTab {
                session_id: "ghost".to_string(),
                tab_id: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn wire_watch_changed_files_deserializes_with_string_id() {
        let json = r#"{"command":"watch_changed_files","args":{"session_id":"s1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::WatchChangedFiles {
                session_id: Some("s1".to_string())
            }
        );
    }

    #[test]
    fn wire_watch_changed_files_deserializes_with_null_id() {
        let json = r#"{"command":"watch_changed_files","args":{"session_id":null}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(cmd, WireCommand::WatchChangedFiles { session_id: None });
    }

    #[test]
    fn wire_watch_changed_files_deserializes_with_absent_id() {
        // The frontend's clear path may omit the field entirely; `serde(default)`
        // accepts the empty-args form too.
        let json = r#"{"command":"watch_changed_files","args":{}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(cmd, WireCommand::WatchChangedFiles { session_id: None });
    }

    #[test]
    fn wire_to_command_watch_changed_files_maps_to_command() {
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::WatchChangedFiles {
                session_id: Some("s1".to_string()),
            })
            .expect("reconstruct");
        match cmd {
            Command::WatchChangedFiles { session_id } => {
                assert_eq!(session_id.as_deref(), Some("s1"));
            }
            _ => panic!("expected Command::WatchChangedFiles variant"),
        }
    }

    #[test]
    fn apply_wire_watch_changed_files_populates_engine_state() {
        // `init_repo` leaves `a.txt` untracked (no commit), so it shows up as an
        // unstaged change once the worktree is watched.
        let repo = init_repo();
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().into_owned();
        engine.sessions.push(session);

        // Empty before the watch.
        assert!(engine.unstaged_files.is_empty());

        let outcome = engine
            .apply_wire(WireCommand::WatchChangedFiles {
                session_id: Some("s1".to_string()),
            })
            .expect("apply_wire");
        // No synchronous status: the changed-files event is the feedback.
        assert!(outcome.status.is_none());

        // The watch is armed immediately, but the changed-files compute now runs
        // OFF the engine actor thread: the lists are empty until the one-shot
        // worker's ChangedFilesReady event drains (as the actor loop does).
        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(engine.unstaged_files.is_empty());

        let event = crate::engine::test_support::recv_changed_files_ready(&mut engine);
        engine.process_worker_event(event);

        assert_eq!(engine.watched_session_id.as_deref(), Some("s1"));
        assert!(
            engine.unstaged_files.iter().any(|f| f.path == "a.txt"),
            "unstaged should contain a.txt: {:?}",
            engine.unstaged_files
        );
    }

    #[test]
    fn apply_wire_watch_changed_files_null_clears() {
        let repo = init_repo();
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().into_owned();
        engine.sessions.push(session);

        engine
            .apply_wire(WireCommand::WatchChangedFiles {
                session_id: Some("s1".to_string()),
            })
            .expect("apply_wire");
        // Drain the off-thread refresh so the lists are populated before we clear.
        let event = crate::engine::test_support::recv_changed_files_ready(&mut engine);
        engine.process_worker_event(event);
        assert!(!engine.unstaged_files.is_empty());

        // Clearing is synchronous: `set_watched_session(None)` empties the lists
        // on the actor thread (no worker), so the engine state reflects it at once.
        engine
            .apply_wire(WireCommand::WatchChangedFiles { session_id: None })
            .expect("apply_wire");

        assert!(engine.watched_session_id.is_none());
        assert!(engine.unstaged_files.is_empty());
    }

    /// Like `init_repo`, but also stages and commits the file so HEAD exists
    /// and `current_branch` resolves a normal (born) branch.
    fn init_repo_with_commit() -> crate::test_scratch::ScratchDir {
        let dir = init_repo();
        let run = |args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    #[test]
    fn wire_add_project_deserializes() {
        let json = r#"{"command":"add_project","args":{"path":"/repo","name":"My Project"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::AddProject {
                path: "/repo".to_string(),
                name: "My Project".to_string(),
                checked: None,
            }
        );
    }

    #[test]
    fn wire_remove_project_deserializes() {
        let json = r#"{"command":"remove_project","args":{"project_id":"p1"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::RemoveProject {
                project_id: "p1".to_string(),
            }
        );
    }

    #[test]
    fn wire_to_command_add_project_builds_persist_add() {
        let repo = init_repo_with_commit();
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::AddProject {
                path: repo.path().to_string_lossy().into_owned(),
                name: String::new(),
                checked: None,
            })
            .expect("reconstruct");
        // canonicalize so the assertion survives symlinked temp dirs (e.g. /tmp -> /private/tmp).
        let expected_path = repo.path().canonicalize().unwrap();
        let expected_name = expected_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
            .to_string();
        match cmd {
            Command::PersistProject { action, .. } => match *action {
                ProjectPersistenceAction::Add { project, .. } => {
                    assert_eq!(PathBuf::from(&project.path), expected_path);
                    assert_eq!(project.name, expected_name);
                }
                other => panic!("expected Add, got {other:?}"),
            },
            _ => panic!("expected Command::PersistProject variant"),
        }
    }

    #[test]
    fn wire_to_command_add_project_rejects_non_repo() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (engine, _tmp) = test_engine();
        let result = engine.wire_to_command(WireCommand::AddProject {
            path: dir.path().to_string_lossy().into_owned(),
            name: String::new(),
            checked: None,
        });
        let err = result.map(|_| ()).unwrap_err();
        assert!(
            err.to_string().contains("not a git repository"),
            "err: {err}"
        );
    }

    /// With the route's check attached, the engine adds what the check read
    /// and asks git nothing: the path here is one git would refuse outright.
    #[test]
    fn apply_wire_add_project_uses_the_routes_check_without_git() {
        let (mut engine, tmp) = test_engine();
        let unread = tmp.path().join("never-looked-at");
        engine
            .apply_wire(WireCommand::AddProject {
                path: "ignored".to_string(),
                name: "Demo".to_string(),
                checked: Some(crate::route_checks::AddProjectChecked {
                    validated: unread.clone(),
                    branch: Some("from-the-check".to_string()),
                    base: "trunk".to_string(),
                }),
            })
            .expect("add");
        let project = engine.projects.first().expect("added");
        assert_eq!(std::path::PathBuf::from(&project.path), unread);
        assert_eq!(project.current_branch, "from-the-check");
        assert_eq!(project.leading_branch.as_deref(), Some("trunk"));
    }

    /// A plain add whose `config.toml` write fails is rolled back, and the
    /// outcome says it was not made, so a route answers it as failed rather
    /// than waiting for a project that will never appear.
    #[test]
    fn a_plain_add_rolled_back_is_not_made_as_failed() {
        let (mut engine, tmp) = test_engine();
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        let outcome = engine
            .apply_wire(WireCommand::AddProject {
                path: "ignored".to_string(),
                name: "Demo".to_string(),
                checked: Some(crate::route_checks::AddProjectChecked {
                    validated: tmp.path().join("repo"),
                    branch: Some("main".to_string()),
                    base: "main".to_string(),
                }),
            })
            .expect("the add is applied and rolled back");
        let status = outcome.status.expect("the rollback's status");
        assert_eq!(status.tone, "error");
        assert!(status.message.contains("was rolled back"), "{status:?}");
        assert_eq!(outcome.not_made, Some(NotMade::Failed));
        assert_eq!(engine.projects, []);
    }

    /// A project registered through a symlinked spelling (a hand edit, a
    /// reload) is still the same folder: the engine refuses the add by the
    /// real location remembered when the project was loaded, not by spelling.
    #[test]
    fn apply_wire_add_project_refuses_a_symlinked_spelling_of_a_project() {
        let (mut engine, tmp) = test_engine();
        let real = tmp.path().join("real-repo");
        std::fs::create_dir_all(&real).unwrap();
        let link = tmp.path().join("linked-repo");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let stored = link.to_string_lossy().into_owned();
        crate::project_browser::resolve_path_key(&stored);
        engine.projects.push(sample_project("p1", &stored));
        let canonical = std::fs::canonicalize(&real).unwrap();

        let refused = engine
            .apply_wire(WireCommand::AddProject {
                path: canonical.to_string_lossy().into_owned(),
                name: String::new(),
                checked: Some(crate::route_checks::AddProjectChecked {
                    validated: canonical.clone(),
                    branch: Some("main".to_string()),
                    base: "main".to_string(),
                }),
            })
            .expect_err("the same folder");
        assert!(
            refused.to_string().contains("already registered"),
            "{refused}"
        );
        assert_eq!(engine.projects.len(), 1);
    }

    /// A project registered between the route's check and the apply is still
    /// refused, synchronously and in the same words, without asking git.
    #[test]
    fn apply_wire_add_project_rechecks_the_registered_projects() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/srv/repo"));
        let refused = engine
            .apply_wire(WireCommand::AddProject {
                path: "/srv/repo".to_string(),
                name: String::new(),
                checked: Some(crate::route_checks::AddProjectChecked {
                    validated: PathBuf::from("/srv/repo"),
                    branch: Some("main".to_string()),
                    base: "main".to_string(),
                }),
            })
            .expect_err("already a project");
        assert_eq!(
            refused.to_string(),
            "/srv/repo is already registered as a project."
        );
        let reasoned = crate::answer::reason_of(&refused);
        assert!(
            reasoned.segments.as_deref().is_some_and(|segments| {
                segments.iter().any(|segment| {
                    matches!(
                        segment,
                        crate::prose::ProseSegment::Name { name, .. } if name == "/srv/repo"
                    )
                })
            }),
            "the folder is a chip on both surfaces, not quoted text: {reasoned:?}"
        );
    }

    #[test]
    fn apply_wire_add_project_surfaces_success_status() {
        // The direct web add path (no branch checkout). The inline Add returns
        // ProjectPersistenceOutcome(Added), which the generic apply_wire tail would
        // drop (no Status reaction); apply_wire must explicitly surface the
        // "Added project …" info so the web client gets a confirmation toast.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        let outcome = engine
            .apply_wire(WireCommand::AddProject {
                path: repo.path().to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("add");
        let status = outcome
            .status
            .expect("a successful add must surface a status");
        assert_eq!(status.tone, "info", "unexpected status: {status:?}");
        assert!(
            status.message.contains("Added project \"Demo\""),
            "unexpected success message: {}",
            status.message
        );
        assert_eq!(engine.projects.len(), 1);
    }

    #[test]
    fn apply_wire_add_project_surfaces_rollback_error() {
        // Direct web add, config write fails: the inline Add rolls back and returns
        // an error Status; apply_wire must surface THAT, not the optimistic success.
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        engine.config_writer = crate::config_queue::ConfigWriteQueue::with_dead_writer();
        let outcome = engine
            .apply_wire(WireCommand::AddProject {
                path: repo.path().to_string_lossy().into_owned(),
                name: "Demo".to_string(),
                checked: None,
            })
            .expect("add");
        let status = outcome
            .status
            .expect("a rolled-back add must surface a status");
        assert_eq!(status.tone, "error", "unexpected status: {status:?}");
        assert!(
            !status.message.contains("Added project \"Demo\""),
            "the optimistic success message leaked: {}",
            status.message
        );
        assert_eq!(engine.projects, []);
    }

    #[test]
    fn wire_to_command_remove_project() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let cmd = engine
            .wire_to_command(WireCommand::RemoveProject {
                project_id: "p1".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::RemoveProject {
                project_id,
                project_name,
            } => {
                assert_eq!(project_id, "p1");
                assert_eq!(project_name, "p1-name");
            }
            _ => panic!("expected Command::RemoveProject variant"),
        }
    }

    #[test]
    fn wire_to_command_remove_project_with_sessions_cascades() {
        // Removing a project with agents no longer errors: it cascades,
        // deleting the agents' records while keeping their worktrees on disk.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let cmd = engine
            .wire_to_command(WireCommand::RemoveProject {
                project_id: "p1".to_string(),
            })
            .expect("removing a project with agents now cascades, not refused");
        assert!(matches!(cmd, Command::RemoveProject { .. }));
    }

    #[test]
    fn wire_to_command_remove_ghost_project_uses_short_id_name() {
        // A "ghost" project id (orphaned sessions, no project record) must not
        // error with "unknown project"; the name falls back to a short id slice.
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "3fc34174-ghost", "feat"));
        let cmd = engine
            .wire_to_command(WireCommand::RemoveProject {
                project_id: "3fc34174-ghost".to_string(),
            })
            .expect("ghost removal must not error");
        match cmd {
            Command::RemoveProject {
                project_id,
                project_name,
            } => {
                assert_eq!(project_id, "3fc34174-ghost");
                assert_eq!(project_name, "3fc34174");
            }
            _ => panic!("expected Command::RemoveProject"),
        }
    }

    #[test]
    fn wire_create_agent_deserializes() {
        let json = r#"{"command":"create_agent","args":{"project_id":"p1","name":"feature-x"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: "feature-x".to_string(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            }
        );
    }

    #[test]
    fn wire_to_command_create_agent_builds_request() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        let cmd = engine
            .wire_to_command(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: "feature-x".to_string(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::NewProject {
                    project,
                    custom_name,
                    use_existing_branch,
                    ..
                } => {
                    assert_eq!(project.id, "p1");
                    assert_eq!(custom_name.as_deref(), Some("feature-x"));
                    assert!(!use_existing_branch);
                }
                other => panic!("expected NewProject, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }

        let cmd = engine
            .wire_to_command(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: String::new(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::NewProject { custom_name, .. } => {
                    assert_eq!(custom_name, None);
                }
                other => panic!("expected NewProject, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    /// A body without the copy field falls back to the config default, which
    /// does not copy.
    #[test]
    fn create_agent_without_copy_field_uses_config_default() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        let json = r#"{"command":"create_agent","args":{"project_id":"p1","name":""}}"#;
        let wire: WireCommand = serde_json::from_str(json).expect("deserialize");
        let cmd = engine.wire_to_command(wire).expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::NewProject {
                    copy_uncommitted_changes,
                    ..
                } => assert!(!copy_uncommitted_changes),
                other => panic!("expected NewProject, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    /// An explicit per-agent false overrides a config default of true.
    #[test]
    fn create_agent_copy_flag_false_overrides_default_true() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.config.defaults.copy_uncommitted_changes_by_default = true;

        let cmd = engine
            .wire_to_command(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: String::new(),
                copy_uncommitted_changes: Some(false),
                use_existing_branch: false,
                name_checked: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::NewProject {
                    copy_uncommitted_changes,
                    ..
                } => assert!(!copy_uncommitted_changes),
                other => panic!("expected NewProject, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    #[test]
    fn wire_to_command_create_agent_unknown_project_errors() {
        let (engine, _tmp) = test_engine();
        let result = engine.wire_to_command(WireCommand::CreateAgent {
            project_id: "ghost".to_string(),
            name: "feature-x".to_string(),
            copy_uncommitted_changes: None,
            use_existing_branch: false,
            name_checked: None,
        });
        let err = result.map(|_| ()).unwrap_err();
        assert!(err.to_string().contains("unknown project"), "err: {err}");
    }

    #[test]
    fn wire_to_command_create_agent_rejects_invalid_names() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        // Raw wire clients can send anything; each of these must be rejected with
        // an actionable message naming the rules.
        for bad in [
            "has space", // spaces aren't valid (the FE converts; raw wire doesn't)
            "-leading",  // can't start with a dash
            "a//b",      // no consecutive slashes
            "trailing/", // can't end with a slash
            "/leading",  // can't start with a slash
            "a..b",      // no ".."
            "x.lock",    // can't end with ".lock"
            "trailing.", // can't end with a dot
        ] {
            let result = engine.wire_to_command(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: bad.to_string(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            });
            let err = result.map(|_| ()).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.contains("Invalid agent name"),
                "expected rejection for {bad:?}, got: {msg}"
            );
        }
    }

    /// A name the route found free is not asked about again on the engine
    /// thread; one nobody asked about still is, and a taken one is refused.
    #[test]
    fn wire_to_command_create_agent_asks_git_only_about_an_unchecked_name() {
        let repo = init_repo_with_commit();
        crate::git::test_support::git_command()
            .args(["branch", "taken"])
            .current_dir(repo.path())
            .status()
            .expect("git branch");
        let (mut engine, _tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", repo.path().to_str().unwrap()));
        let create = |name_checked: Option<String>| WireCommand::CreateAgent {
            project_id: "p1".to_string(),
            name: "taken".to_string(),
            copy_uncommitted_changes: None,
            use_existing_branch: false,
            name_checked,
        };

        let refused = engine
            .wire_to_command(create(None))
            .map(|_| ())
            .expect_err("asked here, the name is taken");
        assert!(refused.to_string().contains("already exists"), "{refused}");
        engine
            .wire_to_command(create(Some("taken".to_string())))
            .expect("the route's answer is taken as given");
    }

    /// A client cannot hand the engine a check of its own: the field is not
    /// read from what it sends.
    #[test]
    fn a_route_check_is_never_read_from_a_client() {
        let json = r#"{"command":"add_project","args":{"path":"/x","name":"","checked":{"validated":"/x","branch":null,"base":"main"}}}"#;
        let command: WireCommand = serde_json::from_str(json).expect("parses");
        assert_eq!(
            command,
            WireCommand::AddProject {
                path: "/x".to_string(),
                name: String::new(),
                checked: None,
            }
        );
    }

    #[test]
    fn wire_to_command_create_agent_accepts_valid_names() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        for good in ["feature-x", "feat/sub-thing", "a_b-c", "AbC123"] {
            let cmd = engine
                .wire_to_command(WireCommand::CreateAgent {
                    project_id: "p1".to_string(),
                    name: good.to_string(),
                    copy_uncommitted_changes: None,
                    use_existing_branch: false,
                    name_checked: None,
                })
                .unwrap_or_else(|e| panic!("expected {good:?} to be accepted, got: {e}"));
            match cmd {
                Command::DispatchCreateAgentRequest { request, .. } => match *request {
                    CreateAgentRequest::NewProject { custom_name, .. } => {
                        assert_eq!(custom_name.as_deref(), Some(good));
                    }
                    other => panic!("expected NewProject, got {other:?}"),
                },
                _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
            }
        }
    }

    #[test]
    fn wire_to_command_create_agent_empty_after_trim_is_none() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));

        // Whitespace-only names trim to empty -> None (server auto-generates),
        // which is valid and must NOT trip the backstop.
        let cmd = engine
            .wire_to_command(WireCommand::CreateAgent {
                project_id: "p1".to_string(),
                name: "   ".to_string(),
                copy_uncommitted_changes: None,
                use_existing_branch: false,
                name_checked: None,
            })
            .expect("whitespace-only name should reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::NewProject { custom_name, .. } => {
                    assert_eq!(custom_name, None);
                }
                other => panic!("expected NewProject, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    #[test]
    fn wire_reorder_projects_deserializes() {
        let json = r#"{"command":"reorder_projects","args":{"project_ids":["c","a","b"]}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::ReorderProjects {
                project_ids: vec!["c".to_string(), "a".to_string(), "b".to_string()],
                expected_project_ids: None,
            }
        );
    }

    #[test]
    fn wire_to_command_reorder_projects_maps_to_command() {
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::ReorderProjects {
                project_ids: vec!["c".to_string(), "a".to_string()],
                expected_project_ids: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::ReorderProjects { project_ids } => {
                assert_eq!(project_ids, vec!["c".to_string(), "a".to_string()]);
            }
            _ => panic!("expected Command::ReorderProjects variant"),
        }
    }

    #[test]
    fn apply_wire_reorder_agents_reorders_and_is_silent() {
        let (mut engine, _tmp) = test_engine();
        for id in ["a", "b"] {
            let session = sample_session(id, "p1", id);
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        let outcome = engine
            .apply_wire(WireCommand::ReorderAgents {
                session_ids: vec!["b".to_string(), "a".to_string()],
            })
            .expect("apply_wire");
        assert!(outcome.status.is_none());
        let ids: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn apply_wire_reorder_agents_invalid_set_errors() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("a", "p1", "a"));
        engine.sessions.push(sample_session("b", "p1", "b"));
        let res = engine.apply_wire(WireCommand::ReorderAgents {
            session_ids: vec!["a".to_string()],
        });
        assert!(res.is_err());
    }

    #[test]
    fn drive_delete_followup_finishes_on_worktree_removed() {
        // The async deletion path: BeginDeleteSession spawned a git-removal
        // worker and did NOT remove the session yet. When the worker reports
        // success, drive_delete_followup must run FinishDeleteSession to
        // completion and report the "removed its worktree" status. This covers
        // the async glue without needing a real git worktree.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let reaction = EventReaction::WorktreeRemoveSucceeded {
            session_id: "s1".to_string(),
            branches: crate::engine::RemovedBranches::Deleted(crate::git::RemoveResult::default()),
            our_busy_message: None,
        };
        let statuses = engine.drive_delete_followup(&reaction);

        assert!(
            !engine.sessions.iter().any(|s| s.id == "s1"),
            "session should be removed after worktree removal"
        );
        assert_eq!(statuses.len(), 1, "expected one status: {statuses:?}");
        assert_eq!(statuses[0].tone, "info");
        assert!(
            statuses[0]
                .message
                .contains("Deleted claude agent \"s1-title\"")
                && statuses[0].message.contains("removed its worktree"),
            "unexpected status: {}",
            statuses[0].message
        );
    }

    #[test]
    fn drive_web_launch_followup_resolves_reconnect_op_in_place() {
        use crate::engine::AgentLaunchReadyOutcome;
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .project_id = "p1".into();

        // Mint the web launch op as `reconnect_session` would: its opaque id keys
        // the busy and the eventual final.
        let op = crate::engine::status_op("Launching agent \"feat\"...").resolve_in_handler(
            |o: &crate::engine::LaunchOutcome| crate::engine::launch_outcome_final(o),
        );
        let op_id = op.id().to_string();
        engine.pending_web_launch_ops.insert("s1".into(), op);
        // A promotion while the launch was in flight moved the live slot to
        // another tab. The question is which arm requested this launch, which
        // only the outcome's snapshot answers: asking the live session would
        // send it down the tab-keyed branch and strand the op's busy forever.
        let mut promoted = session.clone();
        promoted.slot_tab_id = "promoted-tab".to_string();
        engine.sessions.push(promoted);

        let reaction = EventReaction::AgentLaunchReadyView(Box::new(AgentLaunchReadyOutcome {
            tab_id: session.slot_tab_id().to_string(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Reconnected.".into(),
            },
        }));
        let followup = engine.drive_web_launch_followup(&reaction);
        assert_eq!(followup.statuses.len(), 1);
        assert_eq!(followup.statuses[0].tone, "info");
        assert_eq!(followup.statuses[0].message, "Reconnected.");
        assert_eq!(followup.statuses[0].key.as_deref(), Some(op_id.as_str()));
        assert!(engine.pending_web_launch_ops.is_empty());
    }

    /// The web half of the reconnect path, end to end: the ready's final still
    /// arrives on the op's key, so the spinner is replaced rather than stranded,
    /// and it arrives marked quiet so the emitter raises no toast for it.
    #[test]
    fn drive_web_launch_followup_carries_the_quiet_flag_on_a_resumed_reconnect() {
        use crate::engine::AgentLaunchReadyOutcome;
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");

        let op = crate::engine::status_op("Launching agent \"feat\"...").resolve_in_handler(
            |o: &crate::engine::LaunchOutcome| crate::engine::launch_outcome_final(o),
        );
        let op_id = op.id().to_string();
        engine.pending_web_launch_ops.insert("s1".into(), op);

        let reaction = EventReaction::AgentLaunchReadyView(Box::new(AgentLaunchReadyOutcome {
            tab_id: session.slot_tab_id().to_string(),
            session: session.clone(),
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::BOTH,
            view: AgentLaunchReadyView::Reconnect {
                status_message: "Resumed claude agent \"feat\".".into(),
            },
        }));

        let followup = engine.drive_web_launch_followup(&reaction);
        assert_eq!(followup.statuses.len(), 1);
        assert_eq!(
            followup.statuses[0].key.as_deref(),
            Some(op_id.as_str()),
            "the final must stay on the op's key so the spinner is retired"
        );
        assert!(
            followup.statuses[0].quiet_on.web,
            "a resumed pane relaunches and streams, so the browser raises nothing"
        );
    }

    #[test]
    fn drive_web_launch_followup_clears_busy_on_session_missing() {
        use crate::engine::AgentLaunchReadyOutcome;
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .project_id = "p1".into();

        let op = crate::engine::status_op("Launching agent \"feat\"...").resolve_in_handler(
            |o: &crate::engine::LaunchOutcome| crate::engine::launch_outcome_final(o),
        );
        let op_id = op.id().to_string();
        engine.pending_web_launch_ops.insert("s1".into(), op);

        // SessionMissing resolves the op to a CLEAR (no replacement message).
        let reaction = EventReaction::AgentLaunchReadyView(Box::new(AgentLaunchReadyOutcome {
            tab_id: session.slot_tab_id().to_string(),
            session,
            pty_size: (80, 24),
            detached_session_id: None,
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::LOUD,
            view: AgentLaunchReadyView::SessionMissing,
        }));
        let followup = engine.drive_web_launch_followup(&reaction);
        assert_eq!(followup.statuses, Vec::<WireStatus>::new());
        assert_eq!(followup.clear_keys, vec![op_id]);
        assert!(engine.pending_web_launch_ops.is_empty());
    }

    #[test]
    fn drive_web_launch_followup_reconnect_failure_resolves_op_error() {
        let (mut engine, _tmp) = test_engine();
        let op = crate::engine::status_op("Launching agent \"feat\"...").resolve_in_handler(
            |o: &crate::engine::LaunchOutcome| crate::engine::launch_outcome_final(o),
        );
        let op_id = op.id().to_string();
        engine.pending_web_launch_ops.insert("s1".into(), op);

        let reaction =
            EventReaction::AgentLaunchFailedView(Box::new(AgentLaunchFailedOutcome::Reconnect {
                session_id: "s1".into(),
                agent_label: "feat".into(),
                message: "nope".into(),
            }));
        let followup = engine.drive_web_launch_followup(&reaction);
        assert_eq!(followup.statuses.len(), 1);
        assert_eq!(followup.statuses[0].tone, "error");
        assert_eq!(
            followup.statuses[0].message,
            "Reconnect failed for agent \"feat\": nope"
        );
        assert_eq!(followup.statuses[0].key.as_deref(), Some(op_id.as_str()));
    }

    #[test]
    fn drive_web_launch_followup_startup_auto_reopen_failure_is_unkeyed_warning() {
        // No web op is stashed for startup-auto-reopen (it never goes through
        // reconnect_session), so the failure is an UNKEYED warning with the
        // byte-identical message.
        let (mut engine, _tmp) = test_engine();
        let reaction = EventReaction::AgentLaunchFailedView(Box::new(
            AgentLaunchFailedOutcome::StartupAutoReopen {
                session_id: "s1".into(),
                agent_label: "feat".into(),
                message: "boom".into(),
            },
        ));
        let followup = engine.drive_web_launch_followup(&reaction);
        assert_eq!(followup.statuses.len(), 1);
        assert_eq!(followup.statuses[0].tone, "warning");
        assert_eq!(
            followup.statuses[0].message,
            "Couldn't auto-reopen agent \"feat\": boom"
        );
        assert!(followup.statuses[0].key.is_none());
    }

    #[test]
    fn drive_delete_followup_async_vanishes_session_then_resolves_on_completion() {
        // Graceful flow: AsyncStarted means the agent PTY is already SIGTERMed and
        // held for a background reap, so the web VANISHES the session immediately
        // and keeps a keyed busy op for the deferred worktree removal. By the time
        // WorktreeRemoveCompleted reports back the session is gone from the spine,
        // so the final is authored from the snapshot taken when the removal was
        // dispatched: the agent, its project and its branches are still named.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let busy = engine.drive_delete_followup(&begin);
        let busy_key = busy[0].key.clone().expect("busy key");
        assert!(
            !engine.sessions.iter().any(|s| s.id == "s1"),
            "the session vanishes from the spine immediately, not after removal"
        );

        let reaction = EventReaction::WorktreeRemoveSucceeded {
            session_id: "s1".to_string(),
            branches: crate::engine::RemovedBranches::Deleted(crate::git::RemoveResult::default()),
            our_busy_message: None,
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(statuses.len(), 1, "expected one final: {statuses:?}");
        assert_eq!(statuses[0].key.as_deref(), Some(busy_key.as_str()));
        assert_eq!(statuses[0].tone, "info");
        assert_eq!(
            statuses[0].message,
            "Deleted claude agent \"s1-title\" from project \"p1-name\", removed its worktree \
             and deleted its branch \"feat\"."
        );
        assert!(
            engine.pending_delete_ops_web.is_empty(),
            "op must be consumed on resolution"
        );
        assert!(
            engine.pending_delete_reports_web.is_empty(),
            "the snapshot must be consumed with the op"
        );
    }

    /// A branch git REFUSED to delete is still on disk, so the deferred delete's
    /// final must say so in git's own words and take the warning tone rather
    /// than reporting an unqualified success.
    #[test]
    fn drive_delete_followup_async_reports_a_refused_branch_with_gits_reason() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let busy = engine.drive_delete_followup(&begin);
        let busy_key = busy[0].key.clone().expect("busy key");

        let reaction = EventReaction::WorktreeRemoveSucceeded {
            session_id: "s1".to_string(),
            branches: crate::engine::RemovedBranches::Deleted(crate::git::RemoveResult {
                branch: crate::git::BranchDeletion::Refused {
                    reason: "error: cannot delete branch 'feat' used by worktree at '/tmp/other'"
                        .to_string(),
                },
                initial_branch: None,
            }),
            our_busy_message: None,
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(statuses.len(), 1, "expected one final: {statuses:?}");
        assert_eq!(statuses[0].key.as_deref(), Some(busy_key.as_str()));
        assert_eq!(statuses[0].tone, "warning");
        assert!(
            statuses[0]
                .message
                .contains("cannot delete branch 'feat' used by worktree at '/tmp/other'"),
            "git's own reason must reach the user: {}",
            statuses[0].message
        );
        assert!(
            statuses[0].message.contains("is still there"),
            "the line must not claim the branch went: {}",
            statuses[0].message
        );
        assert!(
            statuses[0].sticky,
            "a branch git left on disk is something the user must clean up by hand, so the \
             toast waits for them rather than timing out"
        );
        assert!(
            engine.pending_delete_reports_web.is_empty(),
            "the snapshot must be consumed with the op"
        );
    }

    /// A delete that never removed the worktree must say WHICH agent it was
    /// about: the row is already gone from the browser, so an unnamed failure
    /// leaves the user with a worktree on disk and no idea whose it was. Same
    /// words as the terminal UI's named failure, from the same formatter.
    #[test]
    fn drive_delete_followup_names_the_agent_when_the_removal_fails() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.sessions.push(session);

        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let busy_key = engine.drive_delete_followup(&begin)[0]
            .key
            .clone()
            .expect("busy key");

        let reaction = EventReaction::WorktreeRemoveFailed {
            session_id: "s1".to_string(),
            message: "fatal: not a git repository".into(),
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].key.as_deref(), Some(busy_key.as_str()));
        assert_eq!(statuses[0].tone, "error");
        assert_eq!(
            statuses[0].message,
            "Worktree delete failed for claude agent \"s1-title\": fatal: not a git repository",
        );
        assert!(
            statuses[0].sticky,
            "a half-done delete leaves a worktree on disk, so the toast waits for the user"
        );
        assert!(
            engine.pending_delete_reports_web.is_empty(),
            "the snapshot must be consumed on the failure path too"
        );
    }

    /// A delete whose worktree is kept for programs standing in it deleted the
    /// agent, so the browser hears that and the question, with the question's
    /// answers still attached: a warning that waits, not a failure.
    #[test]
    fn a_delete_kept_for_programs_says_the_agent_went_and_carries_the_question() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let _ = engine.drive_delete_followup(&begin);
        let question =
            crate::folder_programs::question(crate::folder_programs::StopProgramsTarget {
                asked: crate::folder_programs::QuestionId::next(),
                project_id: "p1".to_string(),
                folder: "/w/feat".to_string(),
                delete_branch: false,
                maker_unknown: false,
                programs: vec![crate::folder_programs::NamedProgram {
                    pid: 12,
                    start_time: 7,
                    command: "helper".to_string(),
                    session: 12,
                    session_start: 7,
                    under: None,
                }],
            });

        let statuses = engine.drive_delete_followup(&EventReaction::WorktreeRemoveFailed {
            session_id: "s1".to_string(),
            message: question.clone(),
        });
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].tone, "warning");
        assert!(statuses[0].sticky);
        assert_eq!(
            statuses[0].message,
            format!("Deleted claude agent \"s1-title\". {}", question.message())
        );
        assert!(
            matches!(
                statuses[0].ask,
                Some(crate::status_text::StatusAsk::StopPrograms(_))
            ),
            "the browser opens the question from it: {:?}",
            statuses[0].ask
        );
    }

    /// A delete whose worktree was kept because another worktree is inside it
    /// says the agent was deleted and the worktree kept, with why, as a
    /// warning that waits for the person: nothing failed.
    #[test]
    fn drive_delete_followup_reports_a_worktree_kept_for_one_inside_it_as_kept() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let directory = crate::home_path::shorten_home(Path::new(engine.sessions[0].directory()));
        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let busy_key = engine.drive_delete_followup(&begin)[0]
            .key
            .clone()
            .expect("busy key");

        let reaction = EventReaction::WorktreeRemoveKept {
            session_id: "s1".to_string(),
            reason: "the worktree at /tmp/w/inner, which git lists, is inside it".into(),
            said: crate::engine::KeptSaid::WhyKept,
            branches: Vec::new(),
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].key.as_deref(), Some(busy_key.as_str()));
        assert_eq!(statuses[0].tone, "warning");
        assert_eq!(
            statuses[0].message,
            format!(
                "Deleted claude agent \"s1-title\" from project \"p1-name\". Its worktree \
                 {directory} was kept: the worktree at /tmp/w/inner, which git lists, is inside it."
            ),
        );
        assert!(
            statuses[0].sticky,
            "the agent's row, its last mention, is gone"
        );
    }

    /// With no snapshot behind it there is nothing to name, and the line falls
    /// back to the bare sentence rather than inventing an agent.
    #[test]
    fn drive_delete_followup_falls_back_to_the_bare_failure_without_a_snapshot() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.sessions.push(session);

        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let _ = engine.drive_delete_followup(&begin);
        engine.pending_delete_reports_web.clear();

        let reaction = EventReaction::WorktreeRemoveFailed {
            session_id: "s1".to_string(),
            message: "fatal: not a git repository".into(),
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(statuses.len(), 1);
        assert_eq!(
            statuses[0].message,
            "Worktree delete failed: fatal: not a git repository",
        );
    }

    #[test]
    fn drive_delete_followup_clears_busy_when_session_already_gone() {
        // Edge: another path (e.g. the session's project was removed, taking its
        // sessions with it) dropped the session before the async git-removal
        // worker reported back. The worktree removal still completed, so the
        // keyed busy toast MUST be resolved with a same-key final rather than
        // stranded forever (it would otherwise time out to a spurious Warning).
        // The busy/final now correlate by the op's opaque id (minted in the
        // AsyncStarted branch), not `delete:{id}`.
        let (mut engine, _tmp) = test_engine();
        // Establish the op by driving the AsyncStarted branch.
        let begin = EventReaction::BeginDeleteSessionView(Box::new(
            crate::engine::BeginDeleteSessionView {
                session_id: "s1".to_string(),
                outcome: BeginDeleteSessionOutcome::AsyncStarted {
                    busy_message: "Removing worktree for agent \"feat\"\u{2026}"
                        .to_string()
                        .into(),
                },
                asked_by: crate::engine::DeleteAskedBy::Browser,
                scope: crate::statusline::StatusScope::All,
            },
        ));
        let busy = engine.drive_delete_followup(&begin);
        assert_eq!(busy.len(), 1);
        assert_eq!(busy[0].tone, "busy");
        let busy_key = busy[0].key.clone().expect("busy must carry a key");

        // No session present in `engine.sessions`; the worker reports success.
        let reaction = EventReaction::WorktreeRemoveSucceeded {
            session_id: "s1".to_string(),
            branches: crate::engine::RemovedBranches::Deleted(crate::git::RemoveResult::default()),
            our_busy_message: None,
        };
        let statuses = engine.drive_delete_followup(&reaction);
        assert_eq!(
            statuses.len(),
            1,
            "session-gone success path must still emit a final: {statuses:?}"
        );
        assert_eq!(
            statuses[0].key.as_deref(),
            Some(busy_key.as_str()),
            "the final must carry the same key as the busy"
        );
        assert_eq!(statuses[0].message, "Agent and worktree removed.");
        assert_ne!(statuses[0].tone, "busy", "must resolve, not re-show a busy");
    }

    // ---- fork --------------------------------------------------------------

    #[test]
    fn wire_fork_session_deserializes() {
        let json = r#"{"command":"fork_session","args":{"session_id":"s1","name":"feature-y"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::ForkSession {
                session_id: "s1".to_string(),
                name: "feature-y".to_string(),
            }
        );
    }

    #[test]
    fn wire_to_command_fork_session_builds_request() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        // `sample_session` sets title = Some("s1-title"); source_label must use it.
        engine.sessions.push(sample_session("s1", "p1", "feat"));

        let cmd = engine
            .wire_to_command(WireCommand::ForkSession {
                session_id: "s1".to_string(),
                name: "feature-y".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest {
                request,
                busy_message,
                ..
            } => match *request {
                CreateAgentRequest::ForkSession {
                    project,
                    source_session,
                    source_label,
                    custom_name,
                } => {
                    assert_eq!(project.id, "p1");
                    assert_eq!(source_session.id, "s1");
                    // display_label precedence: title-or-branch.
                    assert_eq!(source_label, "s1-title");
                    assert_eq!(custom_name.as_deref(), Some("feature-y"));
                    // Busy copy mirrors the TUI fork message.
                    assert!(
                        busy_message.contains("Forking agent \"s1-title\" as \"feature-y\""),
                        "unexpected busy message: {busy_message}"
                    );
                }
                other => panic!("expected ForkSession, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    #[test]
    fn wire_to_command_fork_session_label_falls_back_to_branch() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        session.title = None;
        engine.sessions.push(session);

        let cmd = engine
            .wire_to_command(WireCommand::ForkSession {
                session_id: "s1".to_string(),
                name: "feature-y".to_string(),
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest { request, .. } => match *request {
                CreateAgentRequest::ForkSession { source_label, .. } => {
                    assert_eq!(source_label, "feat");
                }
                other => panic!("expected ForkSession, got {other:?}"),
            },
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    #[test]
    fn wire_to_command_fork_session_unknown_session_errors() {
        let (engine, _tmp) = test_engine();
        let err = engine
            .wire_to_command(WireCommand::ForkSession {
                session_id: "ghost".to_string(),
                name: "feature-y".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    /// A project that is not there is refused as an unknown project, by every
    /// command that names one and by a fork whose agent's project is gone.
    #[test]
    fn an_unknown_project_is_refused_as_unknown_by_every_command() {
        use crate::answer::{Reason, Subject};
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "gone", "feat"));
        let ghost = || "ghost".to_string();
        for command in [
            WireCommand::PullProject {
                project_id: ghost(),
            },
            WireCommand::CheckoutProjectDefaultBranch {
                project_id: ghost(),
            },
            WireCommand::ChangeProjectBaseBranch {
                project_id: ghost(),
                branch: "main".to_string(),
            },
            WireCommand::ForkSession {
                session_id: "s1".to_string(),
                name: "feature-y".to_string(),
            },
        ] {
            let err = engine.apply_wire(command).map(|_| ()).unwrap_err();
            let reasoned = crate::answer::reason_of(&err);
            assert_eq!(
                (reasoned.reason, reasoned.subject),
                (Reason::Unknown, Some(Subject::Project)),
                "{err}"
            );
        }
    }

    #[test]
    fn wire_to_command_fork_session_empty_name_errors() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        // Unlike CreateAgent, a fork requires a name (the worker would otherwise
        // reject it). Mirror the TUI prompt's "cannot be empty" rejection.
        for blank in ["", "   "] {
            let err = engine
                .wire_to_command(WireCommand::ForkSession {
                    session_id: "s1".to_string(),
                    name: blank.to_string(),
                })
                .map(|_| ())
                .unwrap_err();
            assert!(
                err.to_string().contains("cannot be empty"),
                "blank {blank:?} err: {err}"
            );
        }
    }

    #[test]
    fn wire_to_command_fork_session_rejects_invalid_name() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        for bad in ["-leading", "a//b", "trailing/", "trailing."] {
            let err = engine
                .wire_to_command(WireCommand::ForkSession {
                    session_id: "s1".to_string(),
                    name: bad.to_string(),
                })
                .map(|_| ())
                .unwrap_err();
            assert!(
                err.to_string().contains("Invalid agent name"),
                "bad {bad:?} err: {err}"
            );
        }
    }

    // ---- rename ----------------------------------------------------------

    #[test]
    fn wire_rename_session_deserializes() {
        let json = r#"{"command":"rename_session","args":{"session_id":"s1","title":"My agent"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "My agent".to_string(),
                rename_branch: false,
            }
        );
    }

    #[test]
    fn apply_wire_rename_session_sets_title_and_persists() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session.title = None;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "  My-agent  ".to_string(),
                rename_branch: false,
            })
            .expect("apply_wire");
        assert_eq!(
            engine.sessions[0].title.as_deref(),
            Some("My-agent"),
            "title should be trimmed and set"
        );
        let status = outcome.status.expect("rename surfaces a status");
        assert_eq!(status.tone, "info");
        assert!(
            status.message.contains("My-agent"),
            "msg: {}",
            status.message
        );
        assert!(
            !status.quiet_on.web,
            "a rename lands on one row's label, which can be off screen entirely"
        );

        // Persisted: a fresh load from the same SQLite file sees the new title.
        let reloaded = engine
            .session_store
            .load_sessions()
            .expect("reload sessions");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("session row");
        assert_eq!(s.title.as_deref(), Some("My-agent"));
    }

    #[test]
    fn apply_wire_rename_session_empty_clears_title() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session.title = Some("old-name".to_string());
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "   ".to_string(),
                rename_branch: false,
            })
            .expect("apply_wire");
        // Cleared back to None -> row shows the branch name again.
        assert_eq!(engine.sessions[0].title, None);
        let status = outcome.status.expect("clear surfaces a status");
        assert!(
            status.message.contains("feat"),
            "clear message names the branch: {}",
            status.message
        );
        assert!(
            !status.quiet_on.web,
            "the fallback name is one the user did not choose, so say which it is"
        );

        let reloaded = engine
            .session_store
            .load_sessions()
            .expect("reload sessions");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("session row");
        assert_eq!(s.title, None, "cleared title should persist");
    }

    #[test]
    fn apply_wire_rename_session_rejects_invalid_title() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let err = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "bad name!".to_string(),
                rename_branch: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            crate::engine::branch_rename_refusal(
                &crate::engine::BranchRenameRejection::MalformedName
            ),
            "the same refusal the terminal UI shows"
        );
    }

    /// A title the database cannot keep is an error on the wire, not a
    /// success, and the agent keeps its old name.
    #[test]
    fn apply_wire_rename_session_reports_a_title_that_could_not_be_saved() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .unwrap()
            .execute_batch(
                "create trigger refuse_session_update before update on agent_sessions \
                 begin select raise(abort, 'disk is full'); end",
            )
            .unwrap();
        let err = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "renamed".to_string(),
                rename_branch: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("disk is full"), "{err}");
        assert_eq!(engine.sessions[0].title.as_deref(), Some("s1-title"));
    }

    /// The branch flag is optional on the wire and means "title only" when
    /// absent, so a client that never sends it renames exactly as before.
    #[test]
    fn wire_rename_session_branch_flag_round_trips_and_defaults_off() {
        let with = WireCommand::RenameSession {
            session_id: "s1".to_string(),
            title: "next".to_string(),
            rename_branch: true,
        };
        let json = serde_json::to_string(&with).expect("serialize");
        assert_eq!(
            serde_json::from_str::<WireCommand>(&json).expect("deserialize"),
            with
        );
        let json = r#"{"command":"rename_session","args":{"session_id":"s1","title":"x"}}"#;
        let WireCommand::RenameSession { rename_branch, .. } =
            serde_json::from_str(json).expect("deserialize")
        else {
            panic!("a rename");
        };
        assert!(!rename_branch);
    }

    /// Ticking the branch box with an empty name is refused over the wire with
    /// the terminal UI's sentence, and changes nothing.
    #[test]
    fn apply_wire_rename_session_refuses_a_branch_rename_to_nothing() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let err = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "  ".to_string(),
                rename_branch: true,
            })
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            crate::engine::branch_rename_refusal(&crate::engine::BranchRenameRejection::EmptyName)
        );
        assert_eq!(engine.sessions[0].title.as_deref(), Some("s1-title"));
    }

    /// With the box ticked the wire rename starts the branch rename and answers
    /// with its keyed busy; the worker's completion carries the final.
    #[test]
    fn apply_wire_rename_session_with_the_branch_answers_a_keyed_busy() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let outcome = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "s1".to_string(),
                title: "renamed".to_string(),
                rename_branch: true,
            })
            .expect("apply_wire");
        let status = outcome.status.expect("a busy");
        assert_eq!(status.tone, "busy");
        assert!(status.key.is_some(), "the final replaces it by key");
        assert!(
            engine.is_in_flight(&crate::engine::InFlightKey::BranchRename("s1".into())),
            "the worker runs"
        );
        // The fixture worktree does not exist, so the check before git refuses and the
        // completion puts the name back.
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the worker answers");
            let completed = matches!(event, WorkerEvent::BranchRenameCompleted { .. });
            engine.process_worker_event(event);
            if completed {
                break;
            }
        }
        assert_eq!(engine.sessions[0].title.as_deref(), Some("s1-title"));
        assert_eq!(engine.sessions[0].branch_name(), Some("feat"));
    }

    /// A STANDALONE agent renames no branch, but its name follows the same
    /// rules as every other agent's, so the wire refuses an invalid one with
    /// the same sentence and leaves the name alone.
    #[test]
    fn apply_wire_rename_session_holds_a_standalone_title_to_the_agent_naming_rules() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_standalone_session("sa1", "/home/someone/My Notes");
        session.title = Some("My-Notes".to_string());
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let err = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "sa1".to_string(),
                title: "  My Notes (2026)  ".to_string(),
                rename_branch: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            crate::engine::branch_rename_refusal(
                &crate::engine::BranchRenameRejection::MalformedName
            ),
        );
        assert_eq!(engine.sessions[0].title.as_deref(), Some("My-Notes"));
    }

    #[test]
    fn apply_wire_rename_session_unknown_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::RenameSession {
                session_id: "ghost".to_string(),
                title: "x".to_string(),
                rename_branch: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    // ---- reconnect -------------------------------------------------------

    #[test]
    fn wire_reconnect_session_deserializes() {
        let json = r#"{"command":"reconnect_session","args":{"session_id":"s1","force":true}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: true,
            }
        );
    }

    #[test]
    fn apply_wire_reconnect_session_unknown_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "ghost".to_string(),
                force: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn apply_wire_reconnect_session_missing_worktree_errors() {
        let (mut engine, _tmp) = test_engine();
        // sample_session points worktree_path at a path that does not exist.
        let session = sample_session("s1", "p1", "feat");
        // dux refuses only a folder it has looked at and found gone.
        let _ = crate::folder_wait::place_now(Path::new(session.directory()));
        engine.sessions.push(session);
        let err = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: false,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("no longer exists"), "err: {err}");
    }

    #[test]
    fn apply_wire_reconnect_session_dispatches_launch() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        // Point the worktree at a real, existing directory so the
        // worktree-exists pre-check passes.
        let wt = tmp.path().join("wt-s1");
        std::fs::create_dir_all(&wt).unwrap();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.to_string_lossy().to_string();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply_wire");
        assert!(
            engine.is_in_flight(&crate::engine::InFlightKey::AgentLaunch(TabId::new(
                "s1-slot"
            ))),
            "reconnect should mark the launch in-flight"
        );
        let status = outcome.status.expect("reconnect surfaces a busy status");
        assert_eq!(status.tone, "busy");
        assert!(
            status.message.contains("Launching agent \"s1-title\""),
            "msg: {}",
            status.message
        );
    }

    #[test]
    fn apply_wire_reconnect_session_force_uses_fresh_busy_copy() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        let wt = tmp.path().join("wt-s1");
        std::fs::create_dir_all(&wt).unwrap();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.to_string_lossy().to_string();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: true,
            })
            .expect("apply_wire");
        let status = outcome
            .status
            .expect("force reconnect surfaces a busy status");
        assert_eq!(status.tone, "busy");
        // Force reconnect uses the "Starting fresh agent" copy, distinct from
        // the normal reconnect's "Launching agent".
        assert!(
            status.message.contains("Starting fresh agent \"s1-title\""),
            "msg: {}",
            status.message
        );
    }

    #[test]
    fn reconnect_session_busy_is_keyed_with_the_web_launch_op_id() {
        // The busy emitted by a successful reconnect dispatch must carry the
        // opaque id of a web launch op stashed in `pending_web_launch_ops` (keyed
        // by session id), so the web can replace it in place when the launch later
        // completes or fails.
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        let wt = tmp.path().join("wt-s1-keyed");
        std::fs::create_dir_all(&wt).unwrap();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.to_string_lossy().to_string();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: false,
            })
            .expect("apply_wire");
        let status = outcome.status.expect("busy status");
        assert_eq!(status.tone, "busy");
        let busy_key = status.key.expect("reconnect busy carries an opaque op id");
        let op = engine
            .pending_web_launch_ops
            .get("s1")
            .expect("the web launch op must be stashed by session id");
        assert_eq!(
            op.id(),
            busy_key,
            "the busy key must match the stashed op's opaque id"
        );
    }

    /// A reconnect whose launch worker cannot start is dux's own failure, not
    /// a refusal of what was asked.
    #[test]
    fn a_reconnect_whose_launch_cannot_start_is_a_failure() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        let mut session = sample_session("s1", "p1", "feat");
        let wt = tmp.path().join("wt-s1-spawn");
        std::fs::create_dir_all(&wt).unwrap();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = wt.to_string_lossy().to_string();
        engine.sessions.push(session);

        crate::engine::fail_next_worker_spawn();
        let err = engine
            .apply_wire(WireCommand::ReconnectSession {
                session_id: "s1".to_string(),
                force: false,
            })
            .map(|_| ())
            .expect_err("the launch could not start");
        assert_eq!(
            crate::answer::reason_of(&err).reason,
            crate::answer::Reason::Failed,
            "{err}"
        );
        assert!(err.to_string().contains("injected test failure"), "{err}");
    }

    // ---- change agent provider ---------------------------------------------

    #[test]
    fn wire_change_agent_provider_deserializes() {
        let json =
            r#"{"command":"change_agent_provider","args":{"session_id":"s1","provider":"codex"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::ChangeAgentProvider {
                session_id: "s1".to_string(),
                provider: "codex".to_string(),
            }
        );
    }

    #[test]
    fn apply_wire_change_agent_provider_swaps_and_persists_when_stopped() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat"); // provider "claude"
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::ChangeAgentProvider {
                session_id: "s1".to_string(),
                provider: "codex".to_string(),
            })
            .expect("apply_wire");
        assert_eq!(engine.sessions[0].provider.as_str(), "codex");
        let status = outcome.status.expect("swap surfaces a status");
        assert_eq!(status.tone, "info");
        assert!(
            status.message.contains("will use codex next launch"),
            "msg: {}",
            status.message
        );
        // Not-running + provider never launched here → "fresh session" note.
        assert!(
            status.message.contains("start a fresh session"),
            "msg: {}",
            status.message
        );

        // Persisted: a fresh load from the same SQLite file sees the new provider.
        let reloaded = engine.session_store.load_sessions().expect("reload");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("row");
        assert_eq!(s.provider.as_str(), "codex");
    }

    #[test]
    fn apply_wire_change_agent_provider_same_provider_is_noop() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat"); // provider "claude"
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .apply_wire(WireCommand::ChangeAgentProvider {
                session_id: "s1".to_string(),
                provider: "claude".to_string(),
            })
            .expect("apply_wire");
        let status = outcome.status.expect("no-op still surfaces a status");
        assert_eq!(status.tone, "info");
        assert!(
            !status.quiet_on.web,
            "the swap did nothing because the state already held, so it says so: {}",
            status.message
        );
        assert!(
            status.message.contains("already uses claude"),
            "msg: {}",
            status.message
        );
        assert_eq!(engine.sessions[0].provider.as_str(), "claude");
    }

    #[test]
    fn apply_wire_change_agent_provider_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .apply_wire(WireCommand::ChangeAgentProvider {
                session_id: "ghost".to_string(),
                provider: "codex".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn apply_wire_change_agent_provider_rejects_unconfigured_provider() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // "frobnicate" is not in the configured provider list: the server must
        // reject it rather than trusting the client.
        let err = engine
            .apply_wire(WireCommand::ChangeAgentProvider {
                session_id: "s1".to_string(),
                provider: "frobnicate".to_string(),
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("not configured"), "err: {err}");
        assert_eq!(engine.sessions[0].provider.as_str(), "claude");
    }

    #[test]
    fn apply_wire_change_agent_provider_warns_when_running() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat"); // provider "claude"
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // Spawn a real `cat` PTY so the session counts as running.
        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            worktree.path(),
            24,
            80,
            engine.config.ui.agent_scrollback_lines,
            &[],
        )
        .expect("spawn cat provider");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let outcome = engine
            .apply_wire(WireCommand::ChangeAgentProvider {
                session_id: "s1".to_string(),
                provider: "codex".to_string(),
            })
            .expect("apply_wire");
        let status = outcome.status.expect("running swap surfaces a status");
        assert_eq!(status.tone, "warning");
        assert!(
            status.message.contains("still running") && status.message.contains("codex"),
            "msg: {}",
            status.message
        );
        assert_eq!(engine.sessions[0].provider.as_str(), "codex");
        // The old provider stays pinned for the running PTY's label.
        assert_eq!(
            engine
                .running_provider_pins
                .get(TabIdRef::new("s1-slot"))
                .map(super::super::model::ProviderKind::as_str),
            Some("claude")
        );

        // Clean up so the PTY doesn't outlive the test.
        engine.providers.remove(TabIdRef::new("s1-slot"));
    }

    // ---- attach existing managed worktree ---------------------------------

    /// Build a real repo (init + one commit) at `<root>/repo`, then add a managed
    /// worktree on a new branch under the engine's managed root
    /// (`<worktrees_root>/<project_name>/<branch>`) so `list_worktrees` +
    /// `classify_project_worktrees` see a genuine adoptable managed entry.
    /// Returns the project (path -> repo) and the canonical managed-worktree path.
    fn engine_with_managed_worktree(
        engine: &crate::engine::Engine,
        branch: &str,
    ) -> (Project, PathBuf) {
        let project = sample_project("p1", "");
        let repo = engine.paths.root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let run = |cwd: &Path, args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(cwd)
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed in {}", cwd.display());
        };
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["config", "user.email", "t@example.com"]);
        run(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("a.txt"), "hello\n").expect("write");
        run(&repo, &["add", "a.txt"]);
        run(&repo, &["commit", "-q", "-m", "init"]);

        // Managed worktree under <worktrees_root>/<project.name>/<branch>.
        let managed_root = engine.paths.worktrees_root.join(&project.name);
        std::fs::create_dir_all(&managed_root).expect("managed root");
        let canonical = crate::test_git::add_dux_worktree(
            &repo,
            branch,
            &managed_root.join(branch),
            &engine.paths.sessions_db_path,
            &project.id,
        );

        let mut project = project;
        project.path = repo.to_string_lossy().to_string();
        (project, canonical)
    }

    #[test]
    fn wire_create_agent_from_worktree_deserializes() {
        let json = r#"{"command":"create_agent_from_worktree","args":{"project_id":"p1","worktree_path":"/wt/feat","name":"my-agent"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: "/wt/feat".to_string(),
                name: "my-agent".to_string(),
                checked: None,
            }
        );
    }

    #[test]
    fn wire_to_command_create_agent_from_worktree_builds_request() {
        let (mut engine, _tmp) = test_engine();
        let (project, worktree_path) = engine_with_managed_worktree(&engine, "orphan");
        engine.projects.push(project);

        let cmd = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: worktree_path.to_string_lossy().to_string(),
                name: "Display Name".replace(' ', "-"),
                checked: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::DispatchCreateAgentRequest {
                request,
                busy_message,
                term_size,
            } => {
                assert_eq!(term_size, (80, 24));
                assert!(
                    busy_message.contains("Starting agent \"Display-Name\" in existing worktree"),
                    "busy: {busy_message}"
                );
                match *request {
                    CreateAgentRequest::ExistingManagedWorktree {
                        project,
                        worktree_path: req_path,
                        branch_name,
                        custom_name,
                    } => {
                        assert_eq!(project.id, "p1");
                        assert_eq!(req_path, worktree_path);
                        assert_eq!(branch_name, "orphan");
                        assert_eq!(custom_name.as_deref(), Some("Display-Name"));
                    }
                    other => panic!("expected ExistingManagedWorktree, got {other:?}"),
                }
            }
            _ => panic!("expected Command::DispatchCreateAgentRequest variant"),
        }
    }

    /// With the route's listing attached, the engine adopts the worktree it
    /// names without listing git's worktrees again.
    #[test]
    fn wire_to_command_create_agent_from_worktree_uses_the_routes_check() {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", tmp.path().to_str().unwrap()));
        let listed = tmp.path().join("not-a-worktree-git-knows");
        let cmd = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: listed.to_string_lossy().into_owned(),
                name: "adopted".to_string(),
                checked: Some(crate::route_checks::AdoptChecked {
                    path: listed.clone(),
                    branch_name: "from-the-check".to_string(),
                    made_by: crate::worker::WorktreeMaker::Dux,
                }),
            })
            .expect("the route's check is taken");
        let Command::DispatchCreateAgentRequest { request, .. } = cmd else {
            panic!("expected a create");
        };
        let CreateAgentRequest::ExistingManagedWorktree {
            worktree_path,
            branch_name,
            ..
        } = *request
        else {
            panic!("expected an adopt");
        };
        assert_eq!(worktree_path, listed);
        assert_eq!(branch_name, "from-the-check");
    }

    /// A standalone agent started in the worktree after the route listed it
    /// takes it: the adopt is refused, as an agent's managed worktree is.
    #[test]
    fn wire_to_command_create_agent_from_worktree_rechecks_standalone_agents() {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", tmp.path().to_str().unwrap()));
        let listed = tmp.path().join("the-worktree");
        // The folder above it known, the two spellings still name one folder.
        let _ = crate::folder_wait::place_now(tmp.path());
        let mut standalone = sample_session("s9", "", "notes");
        standalone.workspace = crate::model::AgentWorkspace::Folder(
            crate::model::FolderWorkspace::chosen(listed.to_string_lossy().into_owned()),
        );
        engine.sessions.push(standalone);

        let refused = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: listed.to_string_lossy().into_owned(),
                name: "adopted".to_string(),
                checked: Some(crate::route_checks::AdoptChecked {
                    path: listed,
                    branch_name: "b".to_string(),
                    made_by: crate::worker::WorktreeMaker::Dux,
                }),
            })
            .map(|_| ())
            .expect_err("an agent holds it now");
        assert!(
            refused
                .to_string()
                .starts_with("Agent \"s9-title\" already works in worktree"),
            "{refused}"
        );
    }

    #[test]
    fn wire_to_command_create_agent_from_worktree_unknown_project_errors() {
        let (engine, _tmp) = test_engine();
        let err = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "ghost".to_string(),
                worktree_path: "/wt/feat".to_string(),
                name: "my-agent".to_string(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown project"), "err: {err}");
    }

    #[test]
    fn wire_to_command_create_agent_from_worktree_rejects_foreign_path() {
        // A path that is not an adoptable managed worktree (here: the project's
        // own repo checkout, which classification excludes) must be rejected:
        // the server never trusts the client's path.
        let (mut engine, _tmp) = test_engine();
        let (project, _managed) = engine_with_managed_worktree(&engine, "orphan");
        let repo_path = project.path.clone();
        engine.projects.push(project);

        let err = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: repo_path,
                name: "my-agent".to_string(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("is the checkout of project \"p1-name\" itself"),
            "err: {err}"
        );
    }

    /// A worktree the person made outside dux's folder starts an agent in
    /// place, as their own.
    #[test]
    fn wire_to_command_create_agent_from_a_persons_worktree_runs_it_in_place() {
        let (mut engine, _tmp) = test_engine();
        let (project, _managed) = engine_with_managed_worktree(&engine, "orphan");
        let mine = engine.paths.root.join("mine");
        let out = crate::git::test_support::git_command()
            .args(["worktree", "add", "-q", "-b", "mine"])
            .arg(&mine)
            .current_dir(&project.path)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "{out:?}");
        engine.projects.push(project);

        let cmd = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: mine.to_string_lossy().into_owned(),
                name: "mine-agent".to_string(),
                checked: None,
            })
            .expect("the person's worktree is accepted");
        let Command::DispatchCreateAgentRequest {
            request,
            busy_message,
            ..
        } = cmd
        else {
            panic!("expected a create");
        };
        assert!(
            busy_message.contains("in your worktree"),
            "busy: {busy_message}"
        );
        let CreateAgentRequest::ExternalWorktree {
            worktree_path,
            branch_name,
            custom_name,
            ..
        } = *request
        else {
            panic!("expected an agent in the person's worktree, got {request:?}");
        };
        assert_eq!(worktree_path, mine.canonicalize().unwrap());
        assert_eq!(branch_name, "mine");
        assert_eq!(custom_name.as_deref(), Some("mine-agent"));
    }

    #[test]
    fn wire_to_command_create_agent_from_worktree_rejects_already_attached() {
        // A managed worktree that already has a live agent session is no longer
        // adoptable; the path must be rejected even though it IS managed.
        let (mut engine, _tmp) = test_engine();
        let (project, managed) = engine_with_managed_worktree(&engine, "orphan");
        engine.projects.push(project);
        // Seed a session on the managed worktree so classification marks it
        // not-selectable.
        let mut session = sample_session("s1", "p1", "orphan");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = managed.to_string_lossy().to_string();
        engine.sessions.push(session);

        let err = engine
            .wire_to_command(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: managed.to_string_lossy().to_string(),
                name: "my-agent".to_string(),
                checked: None,
            })
            .map(|_| ())
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("Agent \"s1-title\" already works in worktree"),
            "err: {err}"
        );
    }

    #[test]
    fn wire_to_command_create_agent_from_worktree_rejects_empty_and_invalid_names() {
        let (mut engine, _tmp) = test_engine();
        let (project, managed) = engine_with_managed_worktree(&engine, "orphan");
        engine.projects.push(project);
        let path = managed.to_string_lossy().to_string();

        // The display-name prompt rejects an empty name (mirroring the TUI's
        // NameNewAgent confirm: "Agent name cannot be empty.").
        for blank in ["", "   "] {
            let err = engine
                .wire_to_command(WireCommand::CreateAgentFromWorktree {
                    project_id: "p1".to_string(),
                    worktree_path: path.clone(),
                    name: blank.to_string(),
                    checked: None,
                })
                .map(|_| ())
                .unwrap_err();
            assert!(
                err.to_string().contains("cannot be empty"),
                "blank {blank:?} err: {err}"
            );
        }

        // And rejects names git's agent-name rules refuse, same as the prompt.
        for bad in ["-leading", "a//b", "trailing/", "trailing."] {
            let err = engine
                .wire_to_command(WireCommand::CreateAgentFromWorktree {
                    project_id: "p1".to_string(),
                    worktree_path: path.clone(),
                    name: bad.to_string(),
                    checked: None,
                })
                .map(|_| ())
                .unwrap_err();
            assert!(
                err.to_string().contains("Invalid agent name"),
                "bad {bad:?} err: {err}"
            );
        }
    }

    #[test]
    fn apply_wire_create_agent_from_worktree_dispatches_and_guards_repeat() {
        // Happy path: the first apply_wire dispatches the create worker (busy is
        // async, so the synchronous outcome is empty and the create is in flight);
        // a repeat hits the in-flight guard like the create/fork flows.
        let (mut engine, _tmp) = test_engine();
        let (project, managed) = engine_with_managed_worktree(&engine, "orphan");
        engine.projects.push(project);
        // Make the provider runnable so the create worker doesn't fail spawning.
        engine.config.providers.commands.insert(
            "claude".to_string(),
            crate::config::ProviderCommandConfig {
                command: "cat".to_string(),
                args: vec![],
                resume_args: None,
                ..Default::default()
            },
        );
        let path = managed.to_string_lossy().to_string();

        let first = engine
            .apply_wire(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: path.clone(),
                name: "adopted".to_string(),
                checked: None,
            })
            .expect("first attach");
        assert!(
            first.status.is_none(),
            "create busy is async, not a synchronous outcome: {:?}",
            first.status
        );
        assert!(
            engine.is_in_flight(&InFlightKey::CreateAgent),
            "the create worker should be in flight after dispatch"
        );

        let second = engine
            .apply_wire(WireCommand::CreateAgentFromWorktree {
                project_id: "p1".to_string(),
                worktree_path: path,
                name: "adopted-again".to_string(),
                checked: None,
            })
            .expect("second attach");
        let status = second.status.expect("repeat surfaces the in-flight guard");
        assert_eq!(status.tone, "error");
        assert!(
            status.message.contains("already being created or forked"),
            "msg: {}",
            status.message
        );
    }

    // --- CreateAgentFromPr ---------------------------------------------------

    /// Flip the engine into the gh-available state so the PR flow's guard passes.
    fn enable_gh(engine: &mut Engine) {
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
    }

    #[test]
    fn wire_create_agent_from_pr_deserializes() {
        let json = r##"{"command":"create_agent_from_pr","args":{"project_id":"p1","pr":"#42","name":"fix"}}"##;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "fix".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            }
        );
    }

    #[test]
    fn wire_create_agent_from_pr_rejected_when_gh_unavailable() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/repo"));
        // gh_status defaults to Unknown and github_integration_enabled to false,
        // so the PR flow is unavailable: the dialog hides it, but a raw client
        // must still be rejected (and must NOT error/panic: graceful refusal).
        let err = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: String::new(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect_err("gh unavailable");
        assert!(
            err.to_string().contains("requires GitHub integration"),
            "msg: {err}"
        );
    }

    #[test]
    fn wire_create_agent_from_pr_rejects_unknown_project() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        let err = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "missing".to_string(),
                pr: "#42".to_string(),
                name: String::new(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect_err("unknown project");
        assert!(err.to_string().contains("unknown project"), "msg: {err}");
    }

    #[test]
    fn wire_create_agent_from_pr_rejects_empty_pr() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/repo"));
        let err = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "   ".to_string(),
                name: String::new(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect_err("empty pr");
        assert!(
            err.to_string()
                .contains("Enter a GitHub PR URL or PR number"),
            "msg: {err}"
        );
    }

    #[test]
    fn wire_create_agent_from_pr_rejects_invalid_name() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        engine.projects.push(sample_project("p1", "/repo"));
        let err = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "/bad//name".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect_err("invalid name");
        assert!(err.to_string().contains("Invalid agent name"), "msg: {err}");
    }

    #[test]
    fn wire_create_agent_from_pr_returns_busy_and_spawns_lookup() {
        let (mut engine, _tmp) = test_engine();
        enable_gh(&mut engine);
        // A real repo with a GitHub origin so the lookup worker can parse the
        // remote and reach the parse stage. The worker shells out to `gh`, which
        // may be absent in CI; the test only asserts the SYNCHRONOUS busy status
        // and that the worker channel receives a PullRequestResolved event
        // (success or failure).
        let repo = init_repo_with_commit();
        let run = |args: &[&str]| {
            let _ = crate::git::test_support::git_command()
                .args(args)
                .current_dir(repo.path())
                .status();
        };
        run(&[
            "remote",
            "add",
            "origin",
            "https://github.com/octocat/Hello-World.git",
        ]);
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project);

        let outcome = engine
            .apply_wire(WireCommand::CreateAgentFromPr {
                project_id: "p1".to_string(),
                pr: "#42".to_string(),
                name: "my-agent".to_string(),
                review_copy: false,
                review_copy_warned: None,
                review_copy_by_flag: false,
                ask_id: None,
            })
            .expect("dispatch lookup");
        let status = outcome.status.expect("synchronous busy status");
        assert_eq!(status.tone, "busy");
        assert!(
            status.message.contains("Resolving PR for project"),
            "msg: {}",
            status.message
        );

        // The lookup worker posts exactly one PullRequestResolved (Ok if gh is
        // installed and the PR resolves, Err otherwise; either way the channel
        // delivers it). Block briefly for the spawned thread.
        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("lookup worker posts a PullRequestResolved event");
        assert!(
            matches!(event, WorkerEvent::PullRequestResolved { .. }),
            "expected PullRequestResolved"
        );
    }

    /// Drain the worker channel and return the message of the first
    /// `CommandWorkerStarted` (busy) event. `spawn_command_worker` posts the
    /// busy status onto the worker channel (not the returned reaction), so the
    /// create dispatch's busy copy surfaces there.
    fn first_command_busy_message(engine: &Engine) -> String {
        first_command_busy_message_opt(engine)
            .expect("expected a CommandWorkerStarted busy event on the worker channel")
    }

    /// The same drain, for a test asserting that NO worker was started.
    fn first_command_busy_message_opt(engine: &Engine) -> Option<String> {
        while let Ok(event) = engine.worker_rx.try_recv() {
            if let WorkerEvent::CommandWorkerStarted(status) = event {
                return Some(status.message);
            }
        }
        None
    }

    /// A repository with a commit, and the origin it names, which carries the
    /// head of pull request 42, so a create's fetch resolves without a network
    /// and the create can run to its end.
    fn repo_with_pull_request_42_on_origin() -> (
        crate::test_scratch::ScratchDir,
        crate::test_scratch::ScratchDir,
    ) {
        let repo = init_repo_with_commit();
        let origin = init_repo_with_commit();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        git(origin.path(), &["update-ref", "refs/pull/42/head", "HEAD"]);
        git(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_string_lossy().as_ref(),
            ],
        );
        (repo, origin)
    }

    /// Process `engine`'s worker events until the operation `record` reads is
    /// no longer running, raising their finals the way the web's status emitter
    /// does.
    fn run_until_the_record_ends(
        engine: &mut Engine,
        record: &dyn Fn(&Engine) -> crate::operations::OperationView,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while record(engine).state == crate::operations::OperationState::Running {
            assert!(
                std::time::Instant::now() < deadline,
                "the create never finished"
            );
            let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(200))
            else {
                continue;
            };
            let reaction = engine.process_worker_event(event);
            for status in wire_statuses_from_reaction(&reaction) {
                let tone = crate::statusline::StatusTone::from_wire(&status.tone);
                if let Some(key) = &status.key
                    && tone != crate::statusline::StatusTone::Busy
                {
                    engine.operations.finish_by_key(
                        key,
                        tone,
                        &status.message,
                        None,
                        std::time::Instant::now(),
                    );
                }
            }
        }
    }

    /// A resolved PR with a `custom_name` drives the create dispatch directly
    /// (no name prompt), building a `CreateAgentRequest::PullRequest` with
    /// `use_existing_branch: false` and the carried name.
    #[test]
    fn drive_pr_lookup_followup_dispatches_create_with_carried_name() {
        let (repo, _origin) = repo_with_pull_request_42_on_origin();
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());

        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 42,
                title: "Fix bug".to_string(),
                state: "OPEN".to_string(),
                head_ref_name: "feature/pr-42".to_string(),
                custom_name: Some("my-agent".to_string()),
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: None,
                project_remote: None,
            }),
            // An id with no registered lookup op, so the followup returns no
            // clear key and resolves nothing: the create busy flows through the
            // worker channel. A client's operation record follows the id.
            status_op_id: Some("op-lookup".to_string()),
        };
        let policy = crate::operations::OperationPolicy {
            unknown_after: std::time::Duration::from_secs(60),
            retention: std::time::Duration::from_secs(60),
        };
        let now = std::time::Instant::now();
        engine.operations.open(
            "op-lookup",
            crate::operations::OperationKind::AgentCreate,
            policy,
            now,
        );
        // The followup dispatches the create worker; the busy status is posted on
        // the worker channel (CommandWorkerStarted), so the followup itself
        // returns no synchronous status on the happy path.
        let followup = engine.drive_pr_lookup_followup(&reaction);
        assert!(
            followup.statuses.is_empty(),
            "create dispatch busy flows via the worker channel, not the return: {:?}",
            followup.statuses
        );
        assert!(
            engine.is_in_flight(&InFlightKey::CreateAgent),
            "the create worker should be in flight after the followup dispatch"
        );
        let busy = first_command_busy_message(&engine);
        assert!(
            busy.contains("my-agent")
                && busy.contains("from PR #42")
                && busy.contains("launching a fresh session"),
            "msg: {busy}"
        );
        // The record now follows the create the lookup handed off to: the
        // lookup's own key ending does not end it, the create's final does.
        let create = engine
            .pending_create_ops
            .keys()
            .next()
            .cloned()
            .expect("the create op");
        let tone = crate::statusline::StatusTone::Info;
        engine
            .operations
            .finish_by_key("op-lookup", tone, "", None, now);
        let record = |engine: &Engine| engine.operations.view("op-lookup", now).unwrap();
        assert_eq!(
            record(&engine).state,
            crate::operations::OperationState::Running
        );
        // Run the create to its end, raising its finals the way the web's
        // status emitter does, and the record resolves to the agent it made.
        run_until_the_record_ends(&mut engine, &record);
        let record = record(&engine);
        assert_eq!(
            record.state,
            crate::operations::OperationState::Succeeded,
            "{}",
            record.message
        );
        let created = engine
            .created_session_for_op(&create)
            .expect("the create made an agent");
        assert_eq!(record.created, vec![created]);
    }

    /// The record a from-PR create answered with follows the create the
    /// lookup handed off to, so a create that fails after the hand-off ends
    /// that record failed, with the create's own sentence.
    #[test]
    fn a_from_pr_create_that_fails_after_the_hand_off_ends_its_record_failed() {
        // The origin has no head for pull request 42, so the create's fetch
        // fails on the worker, after the lookup handed off to it.
        let repo = init_repo_with_commit();
        let origin = init_repo_with_commit();
        let ok = crate::git::test_support::git_command()
            .args(["remote", "add", "origin", &origin.path().to_string_lossy()])
            .current_dir(repo.path())
            .status()
            .expect("spawn git")
            .success();
        assert!(ok, "git remote add failed");
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());
        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 42,
                title: "Fix bug".to_string(),
                state: "OPEN".to_string(),
                head_ref_name: "feature/pr-42".to_string(),
                custom_name: Some("my-agent".to_string()),
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: None,
                project_remote: None,
            }),
            status_op_id: Some("op-lookup".to_string()),
        };
        let now = std::time::Instant::now();
        engine.operations.open(
            "op-lookup",
            crate::operations::OperationKind::AgentCreate,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            now,
        );
        engine.drive_pr_lookup_followup(&reaction);
        assert!(
            !engine.pending_create_ops.is_empty(),
            "the lookup handed off to a create"
        );
        let record = |engine: &Engine| engine.operations.view("op-lookup", now).unwrap();
        run_until_the_record_ends(&mut engine, &record);
        let record = record(&engine);
        assert_eq!(
            record.state,
            crate::operations::OperationState::Failed,
            "{}",
            record.message
        );
        assert!(!record.message.is_empty(), "the create's own sentence");
        assert!(record.created.is_empty(), "{:?}", record.created);
    }

    /// A pull request whose own branch has gone its own way is not turned into
    /// a review copy nobody asked for: the create ends in a status that carries
    /// the question, which is what lets a browser put it to the user.
    #[test]
    fn a_from_pr_create_that_needs_a_review_copy_ends_in_a_status_that_asks() {
        let git = |dir: &std::path::Path, args: &[&str]| {
            let ok = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir)
                .status()
                .expect("spawn git")
                .success();
            assert!(ok, "git {args:?} failed");
        };
        let origin = init_repo_with_commit();
        git(origin.path(), &["commit", "--allow-empty", "-m", "pr work"]);
        git(origin.path(), &["update-ref", "refs/pull/42/head", "HEAD"]);
        let repo = init_repo_with_commit();
        git(
            repo.path(),
            &[
                "remote",
                "add",
                "origin",
                origin.path().to_string_lossy().as_ref(),
            ],
        );
        let own_branch = "feature/pr-42";
        git(repo.path(), &["checkout", "-b", own_branch]);
        git(repo.path(), &["commit", "--allow-empty", "-m", "mine"]);
        git(repo.path(), &["checkout", "-"]);

        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());
        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 42,
                title: "Fix bug".to_string(),
                state: "OPEN".to_string(),
                head_ref_name: own_branch.to_string(),
                custom_name: Some(own_branch.to_string()),
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: Some("req-7".to_string()),
                project_remote: None,
            }),
            status_op_id: None,
        };
        engine.drive_pr_lookup_followup(&reaction);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let asked = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the create never finished"
            );
            let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(200))
            else {
                continue;
            };
            let reaction = engine.process_worker_event(event);
            if let Some(status) = wire_statuses_from_reaction(&reaction)
                .into_iter()
                .find(|status| status.tone == "error")
            {
                break status;
            }
        };
        let Some(crate::status_text::StatusAsk::ReviewCopy(ask)) = &asked.ask else {
            panic!("the refusal carries the question: {asked:?}");
        };
        assert_eq!(ask.warned, "diverged:#42:feature/pr-42-review:");
        assert_eq!(ask.request.as_deref(), Some("req-7"));
        assert!(
            asked
                .message
                .contains("pushes from this agent would land on \"feature/pr-42-review\""),
            "{}",
            asked.message
        );
        assert!(
            !crate::git::local_branch_exists(repo.path(), "feature/pr-42-review"),
            "nothing was made"
        );
    }

    /// When the resolved PR carries no custom name (the TUI path), the follow-up
    /// seeds the head branch as the name, matching the TUI prompt default.
    ///
    /// The fallback is now VALIDATED, so this test's meaning has narrowed: it
    /// pins that a head branch which IS a valid agent name still seeds the name
    /// exactly as before. `feature/head` was already such a name, so the
    /// assertions are unchanged; the sibling test below covers the branch that
    /// is not. Keeping both is the point, since validating the fallback must not
    /// cost the ordinary case its no-typing path.
    #[test]
    fn drive_pr_lookup_followup_seeds_a_valid_head_branch_when_name_absent() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());

        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 7,
                title: "Add feature".to_string(),
                state: "OPEN".to_string(),
                head_ref_name: "feature/head".to_string(),
                custom_name: None,
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: None,
                project_remote: None,
            }),
            status_op_id: None,
        };
        let _ = engine.drive_pr_lookup_followup(&reaction);
        let busy = first_command_busy_message(&engine);
        assert!(
            busy.contains("feature/head"),
            "head branch should seed the name: {busy}"
        );
    }

    /// The web's explicit PR name is already validated where the request is
    /// built, but the FALLBACK was not: with no name sent, the PR's head branch
    /// went straight through as the agent name. A head branch is a remote's
    /// string, not dux's, and a branch may legally hold characters
    /// `is_valid_agent_name` refuses. Refuse it and say what to do instead,
    /// rather than sanitising it into a name the user never chose and cannot
    /// predict.
    #[test]
    fn drive_pr_lookup_followup_refuses_a_head_branch_that_is_not_a_valid_agent_name() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());

        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 7,
                title: "Add feature".to_string(),
                state: "OPEN".to_string(),
                // Legal on the remote, not a legal agent name here.
                head_ref_name: "feature/add colons: & spaces".to_string(),
                custom_name: None,
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: None,
                project_remote: None,
            }),
            status_op_id: Some("op-lookup".to_string()),
        };
        let now = std::time::Instant::now();
        engine.operations.open(
            "op-lookup",
            crate::operations::OperationKind::AgentCreate,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            now,
        );
        let followup = engine.drive_pr_lookup_followup(&reaction);

        let error = followup
            .statuses
            .iter()
            .find(|s| s.tone == "error")
            .unwrap_or_else(|| panic!("expected a refusal: {:?}", followup.statuses));
        assert!(
            error.message.contains("feature/add colons: & spaces"),
            "the refusal must name the branch it refused: {}",
            error.message
        );
        assert!(
            error.message.contains("name"),
            "the refusal must say a name is what to supply: {}",
            error.message
        );
        assert!(
            first_command_busy_message_opt(&engine).is_none(),
            "no create should have been dispatched"
        );
        // A client's record of the create ends on the refusal, which carries no
        // key of its own.
        let record = engine.operations.view("op-lookup", now).unwrap();
        assert_eq!(record.state, crate::operations::OperationState::Failed);
        assert_eq!(record.message, error.message);
    }

    /// The refusal quotes the head branch, which is somebody else's text: the
    /// toast chip and the plain message both arrive without its bidi controls.
    #[test]
    fn drive_pr_lookup_followup_refusal_strips_bidi_controls_from_the_head_branch() {
        let repo = init_repo_with_commit();
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.path_missing = false;
        engine.projects.push(project.clone());

        let reaction = EventReaction::OpenNewAgentPromptForPr {
            pr: Box::new(crate::worker::ResolvedPullRequest {
                project,
                host: "github.com".to_string(),
                owner_repo: "octocat/Hello-World".to_string(),
                number: 7,
                title: "Add feature".to_string(),
                state: "OPEN".to_string(),
                head_ref_name: "feat\u{202E}txt.exe".to_string(),
                custom_name: None,
                review_copy: crate::worker::ReviewCopyConsent::default(),
                ask_id: None,
                project_remote: None,
            }),
            status_op_id: None,
        };
        let followup = engine.drive_pr_lookup_followup(&reaction);
        let error = followup
            .statuses
            .iter()
            .find(|s| s.tone == "error")
            .expect("a refusal");
        assert!(
            error.message.contains("\"feattxt.exe\""),
            "{:?}",
            error.message
        );
        let wire = serde_json::to_string(&error.segments).unwrap();
        assert!(!wire.contains('\u{202E}'), "{wire}");
        assert!(wire.contains("feattxt.exe"), "{wire}");
    }

    /// A create from a pull request that never starts, because the head branch
    /// is no usable name or the create it hands off to is refused, says so under
    /// the lookup's key and to the connection that asked, not to everyone.
    #[test]
    fn a_from_pr_create_that_never_starts_is_told_to_the_asker_under_its_key() {
        use crate::statusline::StatusScope;

        for head in ["feature/add colons: & spaces", "feature/head"] {
            let repo = init_repo_with_commit();
            let (mut engine, _tmp) = test_engine();
            let mut project = sample_project("p1", &repo.path().to_string_lossy());
            project.path_missing = false;
            engine.projects.push(project.clone());
            // A create already running refuses the hand-off of a usable name.
            engine.mark_in_flight(crate::engine::InFlightKey::CreateAgent);
            let op = crate::engine::status_op("Resolving PR...")
                .resolve_in_handler(|o: &crate::engine::WebPrLookupOutcome| match o {
                    crate::engine::WebPrLookupOutcome::HandedOff => crate::engine::Final::clear(),
                    crate::engine::WebPrLookupOutcome::Failed { message } => {
                        crate::engine::Final::error(message.clone())
                    }
                })
                .with_scope(StatusScope::Connection("asker".to_string()));
            let lookup = op.id().to_string();
            engine.pending_web_pr_lookup_ops.insert(lookup.clone(), op);
            let reaction = EventReaction::OpenNewAgentPromptForPr {
                pr: Box::new(crate::worker::ResolvedPullRequest {
                    project,
                    host: "github.com".to_string(),
                    owner_repo: "octocat/Hello-World".to_string(),
                    number: 7,
                    title: "Add feature".to_string(),
                    state: "OPEN".to_string(),
                    head_ref_name: head.to_string(),
                    custom_name: None,
                    review_copy: crate::worker::ReviewCopyConsent::default(),
                    ask_id: None,
                    project_remote: None,
                }),
                status_op_id: Some(lookup.clone()),
            };
            let followup = engine.drive_pr_lookup_followup(&reaction);
            let error = followup
                .statuses
                .iter()
                .find(|s| s.tone == "error")
                .unwrap_or_else(|| panic!("{head}: a failure: {:?}", followup.statuses));
            assert_eq!(error.key.as_deref(), Some(lookup.as_str()), "{head}");
            assert_eq!(
                error.scope,
                StatusScope::Connection("asker".to_string()),
                "{head}"
            );
            assert!(
                !followup.clear_keys.contains(&lookup),
                "{head}: the failure is not cleared away: {:?}",
                followup.clear_keys
            );
        }
    }

    #[test]
    fn drive_pr_lookup_followup_ignores_unrelated_reactions() {
        let (mut engine, _tmp) = test_engine();
        let followup = engine.drive_pr_lookup_followup(&EventReaction::Nothing);
        assert!(followup.statuses.is_empty() && followup.clear_keys.is_empty());
    }

    // ── UpdateMacros wire mapping ───────────────────────────────────────────

    #[test]
    fn wire_update_macros_deserializes() {
        let json = r#"{"command":"update_macros","args":{"entries":[{"name":"greet","text":"hi","surface":"both"}]}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::UpdateMacros {
                entries: vec![WireMacroEntry {
                    name: "greet".to_string(),
                    text: "hi".to_string(),
                    surface: "both".to_string(),
                }],
                version: None,
            }
        );
    }

    #[test]
    fn wire_set_tailscale_mode_deserializes() {
        let json = r#"{"command":"set_tailscale_mode","args":{"mode":"auto"}}"#;
        let cmd: WireCommand = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            cmd,
            WireCommand::SetTailscaleMode {
                mode: "auto".to_string()
            }
        );
    }

    #[test]
    fn setting_the_tailscale_mode_saves_the_tri_state_and_refuses_anything_else() {
        let (mut engine, _tmp) = test_engine();
        assert_eq!(
            engine.config.server.tailscale_mode(),
            crate::config::TailscaleMode::Auto
        );

        for (raw, expected) in [
            ("no", crate::config::TailscaleMode::No),
            ("YES", crate::config::TailscaleMode::Yes),
            ("  auto ", crate::config::TailscaleMode::Auto),
        ] {
            let parsed = engine
                .apply_wire(WireCommand::SetTailscaleMode {
                    mode: raw.to_string(),
                })
                .expect("a tri-state value is accepted");
            assert!(
                parsed.status.is_none(),
                "the sentence a user sees names what happened to the listener, which \
                 only the serve layer knows"
            );
            assert_eq!(engine.config.server.tailscale_mode(), expected);
        }

        // A value outside the tri-state is REFUSED, not degraded: this arrives
        // from a picker, so it is a bug rather than a typo in a file.
        let refused = engine
            .apply_wire(WireCommand::SetTailscaleMode {
                mode: "maybe".to_string(),
            })
            .expect_err("an unknown mode must be refused");
        let message = format!("{refused}");
        assert!(message.contains("maybe"), "{message}");
        assert!(
            message.contains("auto") && message.contains("yes") && message.contains("no"),
            "the refusal must list the valid values: {message}"
        );
        assert_eq!(
            engine.config.server.tailscale_mode(),
            crate::config::TailscaleMode::Auto,
            "and must leave the saved value alone"
        );
    }

    #[test]
    fn mutates_config_static_flags_only_bootstrap_config_writes() {
        // The eager-save config mutations that have no disk-reload to drive a
        // `config.changed` signal: the web actor fires it for these.
        assert!(
            WireCommand::UpdateMacros {
                entries: vec![],
                version: None,
            }
            .mutates_config_static()
        );
        assert!(
            WireCommand::PersistGlobalEnv {
                env: std::collections::BTreeMap::new(),
                version: None,
            }
            .mutates_config_static()
        );
        assert!(WireCommand::SetChangesPaneVisible { visible: true }.mutates_config_static());
        // Without this the raw editor's disk-ahead reconcile never runs after a
        // mode change and no client refetches the bootstrap that carries it.
        assert!(
            WireCommand::SetTailscaleMode {
                mode: "no".to_string()
            }
            .mutates_config_static()
        );
        // A SetInstanceIdentity carrying at least one field may mutate config.
        assert!(
            WireCommand::SetInstanceIdentity {
                title: Some("dux".into()),
                favicon: Some("amber".into()),
            }
            .mutates_config_static()
        );
        assert!(
            WireCommand::SetInstanceIdentity {
                title: Some("dux".into()),
                favicon: None,
            }
            .mutates_config_static()
        );
        // An empty-body SetInstanceIdentity is a true no-op: it must NOT signal a
        // config.changed fan-out (no disk write happens either).
        assert!(
            !WireCommand::SetInstanceIdentity {
                title: None,
                favicon: None,
            }
            .mutates_config_static()
        );
        // ReloadConfig re-reads the whole file and already signals through the
        // reload path; it must NOT double-fire here.
        assert!(!WireCommand::ReloadConfig {}.mutates_config_static());
        // A non-config command never signals a bootstrap refetch.
        assert!(!WireCommand::WatchChangedFiles { session_id: None }.mutates_config_static());
    }

    /// A `SetSettings` with every field `None` (a true no-op patch).
    fn empty_settings_patch() -> WireCommand {
        WireCommand::SetSettings(SettingsPatch::default())
    }

    /// A `SetSettings` carrying only `pr_banner_position`.
    fn pr_banner_position_only_patch(position: &str) -> WireCommand {
        WireCommand::SetSettings(SettingsPatch {
            pr_banner_position: Some(position.to_string()),
            ..Default::default()
        })
    }

    /// A `SetSettings` carrying only `default_provider`.
    fn default_provider_only_patch(provider: &str) -> WireCommand {
        WireCommand::SetSettings(SettingsPatch {
            default_provider: Some(provider.to_string()),
            ..Default::default()
        })
    }

    /// Pins the trick that replaced the presence check's field list: because
    /// every field is an `Option`, "all absent" is exactly `Self::default()`.
    #[test]
    fn settings_patch_any_present_is_false_only_for_an_all_absent_patch() {
        assert!(!SettingsPatch::default().any_present());
        assert!(
            SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            }
            .any_present(),
            "a lone false must still read as present, not as absent"
        );
        assert!(
            SettingsPatch {
                status_clear_seconds: Some(0),
                ..Default::default()
            }
            .any_present(),
            "a lone zero must still read as present"
        );
        assert!(
            SettingsPatch {
                default_provider: Some(String::new()),
                ..Default::default()
            }
            .any_present(),
            "a lone empty string must still read as present"
        );
    }

    /// WIRE PIN. `SetSettings` carries its fields in a newtype payload rather
    /// than inline on the variant. Under this enum's adjacent tagging a newtype
    /// variant flattens its inner struct into `args`, so the envelope is
    /// byte-identical to the inline-field form and existing JSON still parses.
    /// This freezes that property: a future change to the variant's shape that
    /// altered the envelope fails here rather than at a client.
    #[test]
    fn set_settings_wire_json_round_trips_through_args() {
        let json = serde_json::json!({
            "command": "set_settings",
            "args": { "copy_on_select": false },
        });
        let parsed: WireCommand = serde_json::from_value(json.clone()).expect("parse");
        assert_eq!(
            parsed,
            WireCommand::SetSettings(SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            })
        );
        // Absent fields must serialize back out as explicit nulls inside `args`,
        // never leak out of `args`, and re-parse to the same command.
        let reserialized = serde_json::to_value(&parsed).expect("serialize");
        assert_eq!(reserialized["command"], "set_settings");
        assert_eq!(reserialized["args"]["copy_on_select"], false);
        let reparsed: WireCommand = serde_json::from_value(reserialized).expect("re-parse");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn set_settings_mutates_config_static_only_when_a_field_is_present() {
        assert!(!empty_settings_patch().mutates_config_static());
        assert!(pr_banner_position_only_patch("top").mutates_config_static());
        assert!(default_provider_only_patch("codex").mutates_config_static());
    }

    #[test]
    fn a_settings_patch_leaves_the_upload_settings_it_never_names_alone() {
        // `ui.upload_directory` has no Preferences row and deliberately never
        // will (a path needs a directory picker, not a text row).
        // `ui.upload_write_gitignore` now has one, and is kept here as the
        // other half of the same check: a patch that names NEITHER must leave
        // both exactly as they were. A `[ui]` field is only safe if the
        // settings PATCH carries the current value of every field it does not
        // name, so this pins the mechanism rather than the convention:
        // `set_settings` clones the whole running config, mutates only the
        // fields the patch names, and persists that clone.
        let (mut engine, _tmp) = test_engine();
        std::fs::write(
            &engine.paths.config_path,
            "[ui]\nupload_directory = \"tmp/drops\"\nupload_write_gitignore = false\n",
        )
        .expect("seed config");
        engine.config = crate::config::load_config(&engine.paths).expect("config loads");
        assert_eq!(engine.config.ui.upload_directory, "tmp/drops");
        assert!(!engine.config.ui.upload_write_gitignore);

        // An UNRELATED `[ui]` row, one the dialog really does have.
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            }))
            .expect("apply set_settings");
        engine.config_writer.flush();

        assert_eq!(
            engine.config.ui.upload_directory, "tmp/drops",
            "the running config must keep the value it was not asked to change"
        );
        assert!(!engine.config.ui.upload_write_gitignore);

        let disk =
            std::fs::read_to_string(&engine.paths.config_path).expect("read config after flush");
        assert!(
            disk.contains("copy_on_select = false"),
            "the patch itself must have landed, or this test proves nothing:\n{disk}"
        );
        assert!(
            disk.contains("upload_directory = \"tmp/drops\""),
            "a settings PATCH must not reset a [ui] field it never named:\n{disk}"
        );
        assert!(
            disk.contains("upload_write_gitignore = false"),
            "a settings PATCH must not reset a [ui] field it never named:\n{disk}"
        );
        let reloaded = crate::config::load_config(&engine.paths).expect("config loads");
        assert_eq!(reloaded.ui.upload_directory, "tmp/drops");
        assert!(!reloaded.ui.upload_write_gitignore);
    }

    #[test]
    fn set_settings_accepts_a_valid_default_provider_patch() {
        let (mut engine, _tmp) = test_engine();
        let outcome = engine
            .apply_wire(default_provider_only_patch("codex"))
            .expect("dispatch ok");
        assert_eq!(outcome.status.expect("status").tone, "info");
        assert_eq!(engine.config.defaults.provider, "codex");
        // The bootstrap projection picks up the new in-memory value immediately
        // (no restart/reload needed for the running server to reflect it).
        assert_eq!(engine.bootstrap().global_default_provider, "codex");
    }

    #[test]
    fn set_settings_rejects_an_unconfigured_default_provider_and_leaves_config_unchanged() {
        let (mut engine, _tmp) = test_engine();
        let before = engine.config.defaults.provider.clone();
        let err = engine
            .apply_wire(default_provider_only_patch("not-a-real-provider"))
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("not-a-real-provider"), "{err}");
        assert!(err.to_string().contains("not configured"), "{err}");
        assert_eq!(engine.config.defaults.provider, before);
    }

    #[test]
    fn set_settings_clamps_out_of_range_status_clear_seconds() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                status_clear_seconds: Some(u16::MAX),
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert_eq!(
            engine.config.ui.status_clear_seconds,
            crate::config::MAX_STATUS_CLEAR_SECONDS
        );
    }

    #[test]
    fn set_settings_degrades_an_out_of_range_terminal_font_size_to_the_default() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                terminal_font_size: Some(200),
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert_eq!(
            engine.config.ui.terminal_font_size,
            crate::config::DEFAULT_TERMINAL_FONT_SIZE
        );
    }

    #[test]
    fn set_settings_sanitizes_a_terminal_font_family_containing_control_characters() {
        let (mut engine, _tmp) = test_engine();
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                terminal_font_family: Some("Fira Code\n; color: red".to_string()),
                ..Default::default()
            }))
            .expect("dispatch ok");
        // Stored as the web terminal uses it (`effective_terminal_font_family`):
        // only the safe class survives, the declaration's punctuation included.
        assert_eq!(engine.config.ui.terminal_font_family, "Fira Code color red");
    }

    #[test]
    fn set_settings_caps_an_overlong_terminal_font_family_to_200_chars() {
        let (mut engine, _tmp) = test_engine();
        let huge = "a".repeat(10_000);
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                terminal_font_family: Some(huge),
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert_eq!(engine.config.ui.terminal_font_family.chars().count(), 200);
    }

    #[test]
    fn set_settings_accepts_zero_for_attention_grace_seconds() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_grace_seconds = 3;
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                attention_grace_seconds: Some(0),
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert_eq!(engine.config.ui.attention_grace_seconds, 0);
    }

    #[test]
    fn set_settings_rejects_unknown_enum_value_and_leaves_config_unchanged() {
        let (mut engine, _tmp) = test_engine();
        let before = engine.config.ui.pr_banner_position.clone();
        let err = engine
            .apply_wire(pr_banner_position_only_patch("sideways"))
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("PR banner position"), "{err}");
        assert_eq!(engine.config.ui.pr_banner_position, before);
    }

    #[test]
    fn set_settings_empty_patch_is_a_noop() {
        let (mut engine, _tmp) = test_engine();
        let before = engine.config.clone();
        let outcome = engine
            .apply_wire(empty_settings_patch())
            .expect("dispatch ok");
        assert_eq!(
            outcome.status.expect("status").message,
            "Nothing to update."
        );
        assert_eq!(engine.config.ui.copy_on_select, before.ui.copy_on_select);
    }

    #[test]
    fn set_settings_ignores_absent_fields() {
        let (mut engine, _tmp) = test_engine();
        // Not the default, so a reset of the absent field would show.
        engine.config.ui.pr_banner_position = "bottom".to_string();
        engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            }))
            .expect("dispatch ok");
        // pr_banner_position was absent from the patch, so it must be untouched.
        assert_eq!(engine.config.ui.pr_banner_position, "bottom");
    }

    /// A settings patch must disturb nothing outside the fields it carries.
    /// Seeds distinctive values across config areas the patch has no business
    /// touching, applies a single-field patch, and asserts everything else
    /// survived byte for byte. This catches a patch field mapped to the wrong
    /// config field, and it pins that `self.config = candidate` only ever
    /// adopts a candidate differing from the running config in patched fields.
    ///
    /// What it deliberately does NOT catch, stated so nobody mistakes it for a
    /// guard it is not: a future `&mut self` call inserted BETWEEN the clone
    /// and the assign in `set_settings`, whose write the assign would silently
    /// discard. A discarded write is indistinguishable from a write that never
    /// happened, so no black-box test here can observe it. Keeping the clone
    /// and the assign adjacent is what prevents that, not this test.
    #[test]
    fn set_settings_leaves_unpatched_fields_untouched() {
        let (mut engine, _tmp) = test_engine();
        engine.config.macros.entries.insert(
            "greet".to_string(),
            crate::config::MacroEntry {
                text: "hello".to_string(),
                surface: crate::config::MacroSurface::Both,
            },
        );
        engine
            .config
            .env
            .insert("DUX_TEST_KEY".to_string(), "value".to_string());
        engine.config.server.title = "My dux".to_string();
        engine
            .config
            .keys
            .bindings
            .insert("quit".to_string(), vec!["ctrl-q".to_string()]);
        engine.config.shutdown_timeout_seconds = 17;
        let before = engine.config.clone();

        engine
            .apply_wire(pr_banner_position_only_patch("top"))
            .expect("dispatch ok");

        assert_eq!(
            engine.config.ui.pr_banner_position, "top",
            "the patch lands"
        );
        assert_eq!(engine.config.macros, before.macros);
        assert_eq!(engine.config.env, before.env);
        assert_eq!(engine.config.projects, before.projects);
        assert_eq!(engine.config.server, before.server);
        assert_eq!(engine.config.keys, before.keys);
        assert_eq!(engine.config.providers, before.providers);
        assert_eq!(engine.config.defaults, before.defaults);
        assert_eq!(
            engine.config.shutdown_timeout_seconds,
            before.shutdown_timeout_seconds
        );
    }

    /// Pins the whole-struct idempotence compare: a patch whose values already
    /// match the running config reports "Settings unchanged." and writes
    /// nothing. Distinct from the empty-patch no-op, which reports
    /// "Nothing to update." because the client sent no fields at all.
    #[test]
    fn set_settings_unchanged_values_do_not_write() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.pr_banner_position = "top".to_string();
        assert!(
            !engine.paths.config_path.exists(),
            "no config file written yet"
        );

        let outcome = engine
            .apply_wire(pr_banner_position_only_patch("top"))
            .expect("dispatch ok");

        assert_eq!(
            outcome.status.expect("status").message,
            "Settings unchanged."
        );
        engine.config_writer.flush();
        assert!(
            !engine.paths.config_path.exists(),
            "an unchanged patch must not touch disk"
        );
    }

    /// The quiet flag: an accessory-bar-only patch that asks for quiet gets NO
    /// status at all: the bar visibly moving is the feedback, and the write
    /// still lands. Suppression is per request: only a request carrying the
    /// flag is silent, so no other settings write can lose its toast.
    #[test]
    fn set_settings_quiet_accessory_bar_patch_emits_no_status() {
        let (mut engine, _tmp) = test_engine();
        let outcome = engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                mobile_accessory_bar: Some(false),
                quiet: true,
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert!(
            outcome.status.is_none(),
            "a quiet accessory-bar write must emit no status"
        );
        assert!(
            !engine.config.ui.mobile_accessory_bar,
            "the write still lands"
        );
    }

    /// Quiet is honored ONLY for a patch confined to the accessory-bar
    /// field. Any other field present keeps the normal status, so the flag
    /// cannot be used to silence an ordinary settings write.
    #[test]
    fn set_settings_quiet_is_ignored_when_the_patch_touches_other_fields() {
        let (mut engine, _tmp) = test_engine();
        let outcome = engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                mobile_accessory_bar: Some(false),
                copy_on_select: Some(false),
                quiet: true,
                ..Default::default()
            }))
            .expect("dispatch ok");
        let status = outcome.status.expect("status kept for a mixed patch");
        assert!(
            status.quiet_on.web,
            "the Preferences dialog shows every value it just wrote: {}",
            status.message
        );
        assert!(
            status.message.starts_with("Settings updated."),
            "{status:?}"
        );
    }

    /// A quiet accessory-bar patch whose values already match is silent too: the
    /// "Settings unchanged." info is exactly the redundant confirmation the
    /// flag exists to drop.
    #[test]
    fn set_settings_quiet_suppresses_the_unchanged_status_too() {
        let (mut engine, _tmp) = test_engine();
        let already = engine.config.ui.mobile_accessory_bar;
        let outcome = engine
            .apply_wire(WireCommand::SetSettings(SettingsPatch {
                mobile_accessory_bar: Some(already),
                quiet: true,
                ..Default::default()
            }))
            .expect("dispatch ok");
        assert!(outcome.status.is_none());
    }

    /// A patch JSON that predates the quiet flag still deserializes (quiet
    /// defaults to false), so older clients keep their status unchanged.
    #[test]
    fn settings_patch_without_quiet_field_deserializes_as_not_quiet() {
        let patch: SettingsPatch =
            serde_json::from_str(r#"{"mobile_accessory_bar": false}"#).expect("deserialize");
        assert!(!patch.quiet);
        assert_eq!(patch.mobile_accessory_bar, Some(false));
    }

    /// One accepted `SetSettings` field, described end to end: how to seed the
    /// running config with a value that DIFFERS from what the patch sends (so
    /// the row can never pass vacuously), the JSON the patch carries, and how
    /// to read back the config field the value must land in.
    struct SettingsFieldRow {
        /// The key as it appears inside the wire envelope's `args` object.
        key: &'static str,
        seed: fn(&mut crate::config::Config),
        sent: serde_json::Value,
        read: fn(&crate::config::Config) -> String,
        expect: &'static str,
    }

    /// Every field `set_settings` accepts, one row each. Built by hand on
    /// purpose: this table is the loud counterpart to the compiler-enforced
    /// destructure in `set_settings`, and the length assertion below is what
    /// tells a contributor adding a field that a row is owed here too.
    fn settings_field_rows() -> Vec<SettingsFieldRow> {
        let mut rows = layout_and_input_setting_rows();
        rows.extend(timing_attention_and_identity_setting_rows());
        rows
    }

    /// The rows of [`settings_field_rows`] for the layout, the input surfaces,
    /// uploads and the icons.
    fn layout_and_input_setting_rows() -> Vec<SettingsFieldRow> {
        vec![
            SettingsFieldRow {
                key: "copy_on_select",
                seed: |c| c.ui.copy_on_select = true,
                sent: serde_json::json!(false),
                read: |c| c.ui.copy_on_select.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "drag_selects_text",
                seed: |c| c.ui.drag_selects_text = true,
                sent: serde_json::json!(false),
                read: |c| c.ui.drag_selects_text.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "compose_bar",
                seed: |c| c.ui.compose_bar = "auto".to_string(),
                sent: serde_json::json!("never"),
                read: |c| c.ui.compose_bar.clone(),
                expect: "never",
            },
            SettingsFieldRow {
                key: "mobile_accessory_bar",
                seed: |c| c.ui.mobile_accessory_bar = true,
                sent: serde_json::json!(false),
                read: |c| c.ui.mobile_accessory_bar.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "upload_write_gitignore",
                seed: |c| c.ui.upload_write_gitignore = true,
                sent: serde_json::json!(false),
                read: |c| c.ui.upload_write_gitignore.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "upload_pasted_text_chars",
                seed: |c| c.ui.upload_pasted_text_chars = 1_000,
                sent: serde_json::json!(2_500),
                read: |c| c.ui.upload_pasted_text_chars.to_string(),
                expect: "2500",
            },
            SettingsFieldRow {
                key: "auto_reopen_agents",
                seed: |c| c.ui.auto_reopen_agents = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.auto_reopen_agents.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "show_changes_pane",
                seed: |c| c.ui.show_changes_pane = true,
                sent: serde_json::json!(false),
                read: |c| c.ui.show_changes_pane.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "web_notifications",
                seed: |c| c.capabilities.web_notifications = true,
                sent: serde_json::json!(false),
                read: |c| c.capabilities.web_notifications.to_string(),
                expect: "false",
            },
            SettingsFieldRow {
                key: "always_show_tab_strip",
                seed: |c| c.ui.always_show_tab_strip = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.always_show_tab_strip.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "hide_finished_pull_requests",
                seed: |c| c.ui.hide_finished_pull_requests = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.hide_finished_pull_requests.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "tab_reaches_agent",
                seed: |c| c.ui.tab_reaches_agent = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.tab_reaches_agent.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "extended_keys",
                seed: |c| c.ui.extended_keys = "auto".to_string(),
                sent: serde_json::json!("off"),
                read: |c| c.ui.extended_keys.clone(),
                expect: "off",
            },
            SettingsFieldRow {
                key: "nerd_font_icons",
                seed: |c| c.ui.nerd_font_icons = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.nerd_font_icons.to_string(),
                expect: "true",
            },
        ]
    }

    /// The rows of [`settings_field_rows`] for status timing, attention, the
    /// welcome screens, the banner, links, names, the provider and the font.
    fn timing_attention_and_identity_setting_rows() -> Vec<SettingsFieldRow> {
        vec![
            SettingsFieldRow {
                key: "status_clear_seconds",
                seed: |c| c.ui.status_clear_seconds = 6,
                sent: serde_json::json!(11),
                read: |c| c.ui.status_clear_seconds.to_string(),
                expect: "11",
            },
            SettingsFieldRow {
                key: "attention_grace_seconds",
                seed: |c| c.ui.attention_grace_seconds = 3,
                sent: serde_json::json!(9),
                read: |c| c.ui.attention_grace_seconds.to_string(),
                expect: "9",
            },
            SettingsFieldRow {
                key: "hint_toast_limit",
                seed: |c| c.ui.hint_toast_limit = 12,
                sent: serde_json::json!(5_000),
                read: |c| c.ui.hint_toast_limit.to_string(),
                expect: "1000",
            },
            SettingsFieldRow {
                key: "attention_indicator",
                seed: |c| c.ui.attention_indicator = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.attention_indicator.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "attention_on_bell",
                seed: |c| c.ui.attention_on_bell = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.attention_on_bell.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "disable_automated_welcome_screen",
                seed: |c| c.ui.disable_automated_welcome_screen = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.disable_automated_welcome_screen.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "disable_release_notes",
                seed: |c| c.ui.disable_release_notes = false,
                sent: serde_json::json!(true),
                read: |c| c.ui.disable_release_notes.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "pr_banner_position",
                seed: |c| c.ui.pr_banner_position = "bottom".to_string(),
                sent: serde_json::json!("top"),
                read: |c| c.ui.pr_banner_position.clone(),
                expect: "top",
            },
            SettingsFieldRow {
                key: "hyperlinks",
                seed: |c| c.capabilities.hyperlinks = false,
                sent: serde_json::json!(true),
                read: |c| c.capabilities.hyperlinks.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "enable_randomized_pet_name_by_default",
                seed: |c| c.defaults.enable_randomized_pet_name_by_default = false,
                sent: serde_json::json!(true),
                read: |c| c.defaults.enable_randomized_pet_name_by_default.to_string(),
                expect: "true",
            },
            SettingsFieldRow {
                key: "default_provider",
                // `codex` ships in `ProvidersConfig::default()`, so it passes the
                // configured-provider validation while differing from the
                // `claude` default.
                seed: |c| c.defaults.provider = "claude".to_string(),
                sent: serde_json::json!("codex"),
                read: |c| c.defaults.provider.clone(),
                expect: "codex",
            },
            SettingsFieldRow {
                key: "terminal_font_family",
                seed: |c| c.ui.terminal_font_family = "Fira Code".to_string(),
                sent: serde_json::json!("Cascadia Code"),
                read: |c| c.ui.terminal_font_family.clone(),
                expect: "Cascadia Code",
            },
            SettingsFieldRow {
                key: "terminal_font_size",
                seed: |c| c.ui.terminal_font_size = 14,
                sent: serde_json::json!(18),
                read: |c| c.ui.terminal_font_size.to_string(),
                expect: "18",
            },
        ]
    }

    /// ENFORCEMENT TEST. Each field must land in the RUNNING config when it is
    /// the ONLY field in the patch. This is the shape that catches a field
    /// missing from the presence check: with a lone field absent from that
    /// check the patch reads as empty and silently no-ops, while an all-fields
    /// patch would still be non-empty and paper over it.
    /// The patch is built from the wire JSON rather than a Rust literal so the
    /// row exercises the same envelope a client sends.
    #[test]
    fn set_settings_refuses_an_unknown_extended_keys_mode_and_normalizes_a_known_one() {
        let (mut engine, _tmp) = test_engine();
        let refused: WireCommand = serde_json::from_value(serde_json::json!({
            "command": "set_settings",
            "args": { "extended_keys": "kitty" },
        }))
        .expect("build wire command");
        let err = engine
            .apply_wire(refused)
            .expect_err("an unknown mode must be refused");
        assert!(
            err.to_string()
                .contains("unknown extended keys mode \"kitty\""),
            "{err}"
        );
        assert_eq!(engine.config.ui.extended_keys, "auto");

        let accepted: WireCommand = serde_json::from_value(serde_json::json!({
            "command": "set_settings",
            "args": { "extended_keys": " OFF " },
        }))
        .expect("build wire command");
        engine
            .apply_wire(accepted)
            .expect("a known mode is accepted");
        assert_eq!(engine.config.ui.extended_keys, "off");
    }

    #[test]
    fn set_settings_applies_every_field_when_sent_alone() {
        let rows = settings_field_rows();
        assert_eq!(
            rows.len(),
            27,
            "add a row when you add a field to SettingsPatch"
        );
        for row in rows {
            let (mut engine, _tmp) = test_engine();
            (row.seed)(&mut engine.config);
            assert_ne!(
                (row.read)(&engine.config),
                row.expect,
                "{}: the seed must differ from the value being sent, or the row proves nothing",
                row.key
            );
            let command: WireCommand = serde_json::from_value(serde_json::json!({
                "command": "set_settings",
                "args": { row.key: row.sent },
            }))
            .unwrap_or_else(|err| panic!("{}: build wire command: {err}", row.key));
            engine
                .apply_wire(command)
                .unwrap_or_else(|err| panic!("{}: dispatch: {err}", row.key));
            assert_eq!(
                (row.read)(&engine.config),
                row.expect,
                "{}: sent alone, it must land in the running config",
                row.key
            );
        }
    }

    /// A patch of every setting, each changed from what `before` holds.
    fn every_setting_changed_from(before: &crate::config::Config) -> WireCommand {
        // Every value is derived from the current config, so no field can pass
        // by accidentally already holding the value we send.
        WireCommand::SetSettings(SettingsPatch {
            copy_on_select: Some(!before.ui.copy_on_select),
            drag_selects_text: Some(!before.ui.drag_selects_text),
            compose_bar: Some(if before.ui.compose_bar == "never" {
                "always".to_string()
            } else {
                "never".to_string()
            }),
            mobile_accessory_bar: Some(!before.ui.mobile_accessory_bar),
            upload_write_gitignore: Some(!before.ui.upload_write_gitignore),
            upload_pasted_text_chars: Some(before.ui.upload_pasted_text_chars + 1),
            auto_reopen_agents: Some(!before.ui.auto_reopen_agents),
            show_changes_pane: Some(!before.ui.show_changes_pane),
            web_notifications: Some(!before.capabilities.web_notifications),
            always_show_tab_strip: Some(!before.ui.always_show_tab_strip),
            hide_finished_pull_requests: Some(!before.ui.hide_finished_pull_requests),
            tab_reaches_agent: Some(!before.ui.tab_reaches_agent),
            extended_keys: Some(if before.ui.extended_keys == "off" {
                "on".to_string()
            } else {
                "off".to_string()
            }),
            nerd_font_icons: Some(!before.ui.nerd_font_icons),
            status_clear_seconds: Some(before.ui.status_clear_seconds + 1),
            attention_grace_seconds: Some(before.ui.attention_grace_seconds + 1),
            hint_toast_limit: Some(before.ui.hint_toast_limit + 1),
            attention_indicator: Some(!before.ui.attention_indicator),
            attention_on_bell: Some(!before.ui.attention_on_bell),
            pr_banner_position: Some(if before.ui.pr_banner_position == "top" {
                "bottom".to_string()
            } else {
                "top".to_string()
            }),
            hyperlinks: Some(!before.capabilities.hyperlinks),
            enable_randomized_pet_name_by_default: Some(
                !before.defaults.enable_randomized_pet_name_by_default,
            ),
            // `claude` is the default, `codex` is the other provider that ships
            // in `ProvidersConfig::default()`.
            default_provider: Some("codex".to_string()),
            disable_automated_welcome_screen: Some(!before.ui.disable_automated_welcome_screen),
            disable_release_notes: Some(!before.ui.disable_release_notes),
            terminal_font_family: Some(format!("{}-x", before.ui.terminal_font_family)),
            terminal_font_size: Some(before.ui.terminal_font_size + 1),
            // Presentation flag, maps to no config field; false keeps this
            // full-patch round trip on the normal (status-emitting) path.
            quiet: false,
        })
    }

    /// Every setting a full patch wrote holds the same value on disk as in
    /// memory.
    fn assert_disk_agrees_with_memory(disk: &crate::config::Config, after: &crate::config::Config) {
        assert_eq!(disk.ui.copy_on_select, after.ui.copy_on_select);
        assert_eq!(disk.ui.drag_selects_text, after.ui.drag_selects_text);
        assert_eq!(disk.ui.compose_bar, after.ui.compose_bar);
        assert_eq!(disk.ui.extended_keys, after.ui.extended_keys);
        assert_eq!(disk.ui.mobile_accessory_bar, after.ui.mobile_accessory_bar);
        assert_eq!(disk.ui.auto_reopen_agents, after.ui.auto_reopen_agents);
        assert_eq!(disk.ui.show_changes_pane, after.ui.show_changes_pane);
        assert_eq!(
            disk.capabilities.web_notifications,
            after.capabilities.web_notifications
        );
        assert_eq!(
            disk.ui.always_show_tab_strip,
            after.ui.always_show_tab_strip
        );
        assert_eq!(disk.ui.status_clear_seconds, after.ui.status_clear_seconds);
        assert_eq!(
            disk.ui.attention_grace_seconds,
            after.ui.attention_grace_seconds
        );
        assert_eq!(disk.ui.hint_toast_limit, after.ui.hint_toast_limit);
        assert_eq!(disk.ui.attention_indicator, after.ui.attention_indicator);
        assert_eq!(disk.ui.attention_on_bell, after.ui.attention_on_bell);
        assert_eq!(disk.ui.pr_banner_position, after.ui.pr_banner_position);
        assert_eq!(disk.capabilities.hyperlinks, after.capabilities.hyperlinks);
        assert_eq!(
            disk.defaults.enable_randomized_pet_name_by_default,
            after.defaults.enable_randomized_pet_name_by_default
        );
        assert_eq!(disk.defaults.provider, after.defaults.provider);
        assert_eq!(
            disk.ui.disable_automated_welcome_screen,
            after.ui.disable_automated_welcome_screen
        );
        assert_eq!(
            disk.ui.disable_release_notes,
            after.ui.disable_release_notes
        );
        assert_eq!(disk.ui.terminal_font_family, after.ui.terminal_font_family);
        assert_eq!(disk.ui.terminal_font_size, after.ui.terminal_font_size);
    }

    /// ENFORCEMENT TEST. Every field, in one patch, must land in the RUNNING
    /// config AND on disk, and the two must agree. The existing suite asserted
    /// disk content only, which is how a field missing from the copy-back
    /// shipped: the file updated while the engine kept serving the stale value
    /// until the next reload. The patch is an exhaustive literal with no `..`,
    /// so adding a field fails to COMPILE here rather than silently skipping it.
    #[test]
    fn set_settings_round_trips_every_field_into_the_running_config() {
        let (mut engine, _tmp) = test_engine();
        let before = engine.config.clone();
        let patch = every_setting_changed_from(&before);
        engine.apply_wire(patch).expect("dispatch ok");

        let after = &engine.config;
        assert_eq!(after.ui.copy_on_select, !before.ui.copy_on_select);
        assert_eq!(after.ui.drag_selects_text, !before.ui.drag_selects_text);
        assert_eq!(after.ui.compose_bar, "never");
        assert_eq!(
            after.ui.mobile_accessory_bar,
            !before.ui.mobile_accessory_bar
        );
        assert_eq!(
            after.ui.upload_write_gitignore,
            !before.ui.upload_write_gitignore
        );
        assert_eq!(after.ui.auto_reopen_agents, !before.ui.auto_reopen_agents);
        assert_eq!(after.ui.show_changes_pane, !before.ui.show_changes_pane);
        assert_eq!(
            after.capabilities.web_notifications,
            !before.capabilities.web_notifications
        );
        assert_eq!(
            after.ui.always_show_tab_strip,
            !before.ui.always_show_tab_strip
        );
        assert_eq!(
            after.ui.hide_finished_pull_requests,
            !before.ui.hide_finished_pull_requests
        );
        assert_eq!(after.ui.tab_reaches_agent, !before.ui.tab_reaches_agent);
        assert_eq!(after.ui.extended_keys, "off");
        assert_eq!(after.ui.nerd_font_icons, !before.ui.nerd_font_icons);
        assert_eq!(
            after.ui.status_clear_seconds,
            before.ui.status_clear_seconds + 1
        );
        assert_eq!(
            after.ui.attention_grace_seconds,
            before.ui.attention_grace_seconds + 1
        );
        assert_eq!(after.ui.hint_toast_limit, before.ui.hint_toast_limit + 1);
        assert_eq!(after.ui.attention_indicator, !before.ui.attention_indicator);
        assert_eq!(after.ui.attention_on_bell, !before.ui.attention_on_bell);
        assert_ne!(after.ui.pr_banner_position, before.ui.pr_banner_position);
        assert_eq!(
            after.capabilities.hyperlinks,
            !before.capabilities.hyperlinks
        );
        assert_eq!(
            after.defaults.enable_randomized_pet_name_by_default,
            !before.defaults.enable_randomized_pet_name_by_default
        );
        assert_eq!(after.defaults.provider, "codex");
        assert_eq!(
            after.ui.disable_automated_welcome_screen,
            !before.ui.disable_automated_welcome_screen
        );
        assert_eq!(
            after.ui.disable_release_notes,
            !before.ui.disable_release_notes
        );
        assert_eq!(
            after.ui.terminal_font_family,
            format!("{}-x", before.ui.terminal_font_family)
        );
        assert_eq!(
            after.ui.terminal_font_size,
            before.ui.terminal_font_size + 1
        );

        // Disk must agree with memory. Asserting only one of the two is what
        // let the copy-back drift out of step with the eager write.
        engine.config_writer.flush();
        let raw = std::fs::read_to_string(&engine.paths.config_path).expect("read config");
        let disk: crate::config::Config = toml::from_str(&raw).expect("parse config");
        assert_disk_agrees_with_memory(&disk, after);
    }

    #[test]
    fn wire_to_command_update_macros_builds_ordered_map() {
        let (engine, _tmp) = test_engine();
        let cmd = engine
            .wire_to_command(WireCommand::UpdateMacros {
                entries: vec![
                    WireMacroEntry {
                        name: "zebra".to_string(),
                        text: "z".to_string(),
                        surface: "agent".to_string(),
                    },
                    WireMacroEntry {
                        name: "alpha".to_string(),
                        text: "a".to_string(),
                        surface: "terminal".to_string(),
                    },
                ],
                version: None,
            })
            .expect("reconstruct");
        match cmd {
            Command::ChangeConfigSet(ConfigSetChange::ReplaceMacros { macros, read_at }) => {
                let names: Vec<&String> = macros.entries.keys().collect();
                assert_eq!(names, vec!["zebra", "alpha"]);
                assert_eq!(
                    macros.entries["alpha"].surface,
                    crate::config::MacroSurface::Terminal
                );
                assert_eq!(read_at, None);
            }
            _ => panic!("expected the whole-list replacement"),
        }
    }

    /// `Command` does not derive `Debug`, so the validation tests inspect the
    /// `Err` arm directly rather than using `expect_err`/`unwrap_err` (which
    /// require the `Ok` type to be `Debug`).
    fn update_macros_err(engine: &Engine, entries: Vec<WireMacroEntry>) -> String {
        match engine.wire_to_command(WireCommand::UpdateMacros {
            entries,
            version: None,
        }) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("expected an error"),
        }
    }

    #[test]
    fn wire_to_command_update_macros_rejects_empty_name() {
        let (engine, _tmp) = test_engine();
        let err = update_macros_err(
            &engine,
            vec![WireMacroEntry {
                name: "  ".to_string(),
                text: "x".to_string(),
                surface: "both".to_string(),
            }],
        );
        assert!(err.contains("Macro name cannot be empty"), "got: {err}");
    }

    #[test]
    fn wire_to_command_update_macros_rejects_duplicate_name() {
        let (engine, _tmp) = test_engine();
        let err = update_macros_err(
            &engine,
            vec![
                WireMacroEntry {
                    name: "dup".to_string(),
                    text: "a".to_string(),
                    surface: "both".to_string(),
                },
                WireMacroEntry {
                    name: "dup".to_string(),
                    text: "b".to_string(),
                    surface: "both".to_string(),
                },
            ],
        );
        assert!(err.contains("already in use"), "got: {err}");
    }

    #[test]
    fn wire_to_command_update_macros_rejects_empty_text() {
        let (engine, _tmp) = test_engine();
        let err = update_macros_err(
            &engine,
            vec![WireMacroEntry {
                name: "blank".to_string(),
                text: String::new(),
                surface: "both".to_string(),
            }],
        );
        assert!(err.contains("has no text"), "got: {err}");
    }

    #[test]
    fn wire_to_command_update_macros_rejects_unknown_surface() {
        let (engine, _tmp) = test_engine();
        let err = update_macros_err(
            &engine,
            vec![WireMacroEntry {
                name: "weird".to_string(),
                text: "x".to_string(),
                surface: "sideways".to_string(),
            }],
        );
        assert!(err.contains("unknown surface"), "got: {err}");
    }

    #[test]
    fn apply_wire_update_macros_adopts_and_round_trips_through_real_config_writer() {
        // Two things proven here: (1) apply_wire(UpdateMacros) validates, adopts
        // the new macros into the engine config immediately, and eager-saves
        // through the config writer (returning a synchronous success status); (2)
        // the persisted [macros] table preserves user comments via the in-place
        // patch the writer performs.
        let (mut engine, _tmp) = test_engine();
        // Seed an existing config file with a user comment so the in-place patch
        // path runs and comment preservation is meaningful.
        std::fs::write(&engine.paths.config_path, "# user comment\n").expect("seed config");

        let outcome = engine
            .apply_wire(WireCommand::UpdateMacros {
                entries: vec![WireMacroEntry {
                    name: "greet".to_string(),
                    text: "hello\nworld".to_string(),
                    surface: "agent".to_string(),
                }],
                version: None,
            })
            .expect("apply_wire");
        let status = outcome.status.expect("save status");
        assert_eq!(status.tone, "info");

        assert!(engine.config.macros.entries.contains_key("greet"));

        // The eager save wrote through the queue; flush so it lands deterministically.
        engine.config_writer.flush();
        let written = std::fs::read_to_string(&engine.paths.config_path).expect("read back");
        assert!(written.contains("[macros]"), "macros table: {written}");
        assert!(written.contains("greet"), "macro name: {written}");
        assert!(written.contains("surface"), "surface key: {written}");
        assert!(
            written.contains("# user comment"),
            "user comment should survive the in-place patch: {written}"
        );

        let reloaded: crate::config::Config = toml::from_str(&written).expect("reparse");
        let entry = reloaded.macros.entries.get("greet").expect("greet entry");
        assert_eq!(entry.text, "hello\nworld");
        assert_eq!(entry.surface, crate::config::MacroSurface::Agent);
    }

    #[test]
    fn wire_statuses_surface_config_reload_failure() {
        let msg = "bad key 'foo' in [keys]".to_string();
        let bare = EventReaction::OpenConfigReloadFailedModal(msg.clone());
        let s = wire_statuses_from_reaction(&bare);
        assert_eq!(s.len(), 1, "bare reload failure must produce one status");
        assert_eq!(s[0].tone, "error");
        assert!(s[0].message.contains("Config reload failed"));
        assert!(s[0].message.contains("bad key 'foo'"));

        // The deferred-reload path wraps it in Multi; the Multi arm recurses.
        let wrapped = EventReaction::Multi(vec![EventReaction::OpenConfigReloadFailedModal(msg)]);
        let s = wire_statuses_from_reaction(&wrapped);
        assert_eq!(
            s.len(),
            1,
            "Multi-wrapped reload failure must still be one status"
        );
        assert_eq!(s[0].tone, "error");
    }

    #[test]
    fn wire_statuses_surface_worktree_list_failure() {
        let bare = EventReaction::ProjectWorktreesArrived {
            project_id: "p1".to_string(),
            result: Err("git worktree list failed".to_string()),
            status_op_id: None,
        };
        let s = wire_statuses_from_reaction(&bare);
        assert_eq!(
            s.len(),
            1,
            "a failed worktree listing must produce one status"
        );
        assert_eq!(s[0].tone, "error");
        assert!(s[0].message.contains("Failed to list worktrees"));

        // A SUCCESSFUL listing must stay silent on the status stream (it has its
        // own ProjectWorktrees reply path); only the Err arm surfaces.
        let ok = EventReaction::ProjectWorktreesArrived {
            project_id: "p1".to_string(),
            result: Ok(Vec::new()),
            status_op_id: None,
        };
        assert!(
            wire_statuses_from_reaction(&ok).is_empty(),
            "a successful worktree listing must not emit a status"
        );
    }

    #[test]
    fn wire_status_sticky_defaults_to_false_and_round_trips() {
        // Every constructor starts non-sticky, the builder is the only way in,
        // and a payload from an older peer that has no `sticky` field at all
        // deserializes to false rather than failing.
        assert!(!WireStatus::new("error", "boom").sticky);
        assert!(!WireStatus::keyed("k", "error", "boom").sticky);
        let marked = WireStatus::new("error", "boom").sticky();
        assert!(marked.sticky);
        let json = serde_json::to_string(&marked).unwrap();
        assert!(json.contains("\"sticky\":true"), "got {json}");
        let back: WireStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, marked);
        let legacy: WireStatus =
            serde_json::from_str(r#"{"tone":"error","message":"boom"}"#).unwrap();
        assert!(!legacy.sticky, "an absent field must read as not sticky");
    }

    #[test]
    fn a_sticky_final_reaches_the_wire_status_unchanged() {
        // The chain a marked call site depends on: `Final::sticky()` sets the
        // flag, `into_reaction` copies it onto the `StatusUpdate`, and
        // `WireStatus::from_update` copies it onto the wire. A break anywhere in
        // that chain silently un-sticks every marked site at once.
        use crate::engine::{EventReaction, Final, ResolvedFinal};
        let reaction = ResolvedFinal::new("k", Final::error("Worktree delete failed.").sticky())
            .into_reaction();
        let EventReaction::Status(update) = reaction else {
            panic!("expected a Status reaction");
        };
        assert!(update.sticky, "the update must carry the flag");
        assert!(
            WireStatus::from_update(&update).sticky,
            "the wire status must carry the flag"
        );
        // The control: an unmarked final of the same tone is not sticky.
        let plain = ResolvedFinal::new("k", Final::error("Push failed.")).into_reaction();
        let EventReaction::Status(plain) = plain else {
            panic!("expected a Status reaction");
        };
        assert!(!plain.sticky);
        assert!(!WireStatus::from_update(&plain).sticky);
    }

    #[test]
    fn wire_status_keyed_constructor_sets_key() {
        let s = WireStatus::keyed("pull", "busy", "Pulling\u{2026}");
        assert_eq!(s.key.as_deref(), Some("pull"));
        assert_eq!(s.tone, "busy");
        assert_eq!(s.message, "Pulling\u{2026}");

        let plain = WireStatus::new("info", "Saved.");
        assert_eq!(plain.key, None);
        // Unkeyed status omits the key field from JSON (skip_serializing_if).
        let json = serde_json::to_string(&plain).unwrap();
        assert!(
            !json.contains("\"key\""),
            "unkeyed status must omit key: {json}"
        );

        let built = WireStatus::new("info", "Done.").with_key("op-123");
        assert_eq!(built.key.as_deref(), Some("op-123"));
        let keyed_json = serde_json::to_string(&s).unwrap();
        assert!(
            keyed_json.contains("\"key\""),
            "keyed status must include key: {keyed_json}"
        );
        assert!(
            keyed_json.contains("\"pull\""),
            "key value must appear in JSON: {keyed_json}"
        );
    }

    #[test]
    fn wire_statuses_key_config_reload_and_worktree_failures() {
        let r = EventReaction::OpenConfigReloadFailedModal("x".into());
        assert_eq!(
            wire_statuses_from_reaction(&r)[0].key.as_deref(),
            Some("config-reload")
        );

        let r = EventReaction::ProjectWorktreesArrived {
            project_id: "p1".into(),
            result: Err("boom".into()),
            status_op_id: None,
        };
        assert_eq!(
            wire_statuses_from_reaction(&r)[0].key.as_deref(),
            Some("worktree-list:p1")
        );
    }

    #[test]
    fn wire_statuses_launch_views_emit_nothing_finals_are_op_resolved() {
        // Every launch View reaction now emits NOTHING through
        // `wire_statuses_from_reaction`: create finals are resolved engine-side and
        // ride as a sibling `Status`; reconnect / force-restart / startup-auto-
        // reopen finals are resolved per-surface in `drive_web_launch_followup`.
        let session = sample_session("s1", "p1", "feat");

        for view in [
            AgentLaunchReadyView::CreateCommitted {
                status_message: "Launched.".to_string().into(),
                startup_result_error: None,
            },
            AgentLaunchReadyView::CreatePersistFailed {
                error: "db error".to_string(),
            },
            AgentLaunchReadyView::Reconnect {
                status_message: "ok".to_string().into(),
            },
            AgentLaunchReadyView::SessionMissing,
            AgentLaunchReadyView::StartupAutoReopen,
        ] {
            let outcome = crate::engine::AgentLaunchReadyOutcome {
                tab_id: session.slot_tab_id().to_string(),
                session: session.clone(),
                pty_size: (24, 80),
                detached_session_id: None,
                wants_fullscreen: false,
                status_quiet: QuietSurfaces::LOUD,
                view,
            };
            assert_eq!(
                wire_statuses_from_reaction(&EventReaction::AgentLaunchReadyView(Box::new(
                    outcome
                ))),
                Vec::<WireStatus>::new()
            );
        }

        for outcome in [
            AgentLaunchFailedOutcome::Reconnect {
                session_id: "s1".to_string(),
                agent_label: "feat".to_string(),
                message: "nope".to_string().into(),
            },
            AgentLaunchFailedOutcome::ForceReconnect {
                session_id: "s2".to_string(),
                agent_label: "feat".to_string(),
                message: "nope".to_string().into(),
            },
            AgentLaunchFailedOutcome::StartupAutoReopen {
                session_id: "s3".to_string(),
                agent_label: "feat".to_string(),
                message: "nope".to_string().into(),
            },
            AgentLaunchFailedOutcome::Create {
                project_id: Some("p1".to_string()),
                message: "boom".to_string().into(),
            },
            AgentLaunchFailedOutcome::ResumeFallback,
        ] {
            assert_eq!(
                wire_statuses_from_reaction(&EventReaction::AgentLaunchFailedView(Box::new(
                    outcome
                ))),
                Vec::<WireStatus>::new()
            );
        }
    }

    #[test]
    fn pull_project_routes_through_status_op_correlating_busy_and_final() {
        // The domain-ful pull op declares its messages at dispatch via a
        // StatusOp; the busy and the worker-resolved final share the op's own
        // opaque id (no author-written key), so the web toast is replaced in
        // place rather than stranded.
        let (mut engine, _tmp) = test_engine();
        let repo = std::path::PathBuf::from("/tmp/does-not-exist-pull-wt");
        // spawn_command_worker delivers the busy via a CommandWorkerStarted
        // event and returns Nothing, so drain the busy event first.
        let dispatched = engine
            .apply(Command::Pull {
                repo_path: repo,
                target: crate::worker::PullTarget::Project {
                    project_id: "p1".into(),
                    project_name: "Demo".into(),
                    leading_branch: Some("main".into()),
                },
                busy_message: "Refreshing\u{2026}".into(),
                already_running_message: "Already refreshing.".into(),
            })
            .expect("pull dispatch");
        assert!(matches!(dispatched, EventReaction::Nothing));
        let busy_ev = engine.worker_rx.recv().expect("busy event");
        let busy_id = match engine.process_worker_event(busy_ev) {
            EventReaction::Status(s) => {
                assert_eq!(s.tone, StatusTone::Busy);
                s.key.expect("busy carries an opaque id")
            }
            _ => panic!("expected a pending Busy Status"),
        };
        let ev = engine.worker_rx.recv().expect("completion event");
        match engine.process_worker_event(ev) {
            EventReaction::Status(s) => {
                assert_eq!(
                    s.key.as_deref(),
                    Some(busy_id.as_str()),
                    "the final must carry the same opaque id as the busy"
                );
                // The refresh is best-effort: a failure is a WARNING that says
                // the project continues from the local branch state.
                assert_eq!(s.tone, StatusTone::Warning);
                assert!(
                    s.message
                        .starts_with("Could not refresh \"Demo\" from origin:")
                        && s.message
                            .contains("Continuing from the local branch state."),
                    "unexpected message: {}",
                    s.message
                );
            }
            _ => panic!("expected a correlated warning final"),
        }
    }

    #[test]
    fn push_routes_through_status_op_correlating_busy_and_final() {
        // Push dispatches through a StatusOp: the pending Busy and the
        // worker-resolved final share the op's own opaque id so the web toast is
        // replaced in place rather than stranded.
        let (mut engine, _tmp) = test_engine();
        let worktree = std::path::PathBuf::from("/tmp/does-not-exist-push-wt");

        let pending = engine
            .apply(Command::Push {
                worktree_path: worktree,
            })
            .expect("push dispatch");
        let busy_id = match pending {
            EventReaction::Status(s) => {
                assert_eq!(s.tone, StatusTone::Busy);
                s.key.expect("busy carries an opaque id")
            }
            _ => panic!("expected a pending Busy Status"),
        };

        // The worker refuses (no agent works at the bogus path); its resolved
        // final must carry the id.
        let ev = engine.worker_rx.recv().expect("completion event");
        match engine.process_worker_event(ev) {
            EventReaction::Status(s) => {
                assert_eq!(
                    s.key.as_deref(),
                    Some(busy_id.as_str()),
                    "the final must carry the same opaque id as the busy"
                );
                assert_eq!(s.tone, StatusTone::Error);
                assert!(
                    s.message.starts_with("dux did not push:"),
                    "unexpected message: {}",
                    s.message
                );
            }
            _ => panic!("expected a correlated error final"),
        }
    }

    #[test]
    fn create_agent_failed_event_resolves_the_op_on_its_opaque_id() {
        // CreateAgentFailed resolves the shared create op so the web dismisses the
        // "Creating a new agent…" spinner in place, replaced by the error final on
        // the op's own opaque id.
        let (mut engine, _tmp) = test_engine();
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |o: &crate::engine::CreateLaunchOutcome| match o {
                crate::engine::CreateLaunchOutcome::Failed { message, .. } => {
                    crate::engine::Final::error(message.clone())
                }
                _ => crate::engine::Final::clear(),
            },
        );
        let op_id = op.id().to_string();
        engine.pending_create_ops.insert(op_id.clone(), op);

        let reaction = engine.process_worker_event(WorkerEvent::CreateAgentFailed {
            status_op_id: op_id.clone(),
            attempted_name: None,
            message: "worker panicked".to_string().into(),
        });
        // Project the engine reaction through the wire to confirm the web sees the
        // keyed error on the op's id.
        let statuses = wire_statuses_from_reaction(&reaction);
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].key.as_deref(), Some(op_id.as_str()));
        assert_eq!(statuses[0].tone, "error");
        assert_eq!(statuses[0].message, "worker panicked");
    }
}
